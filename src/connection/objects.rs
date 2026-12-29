//! Finding out what the types of objects are.

use super::{Connection, Inner};
use crate::error::{Error, Result};
use crate::object::{Attribute, Image, Kind, ObjectType, Shape};
use crate::params::{Named, Params as _};
use crate::reply::Reply;
use crate::row::Row;
use crate::value::{OracleType, Value};

impl Connection {
    /// Finds a type that was made with `CREATE TYPE`, or one of a package, by its name:
    /// `lab.address`, `address` or `lab.billing.lines`. The connection remembers it.
    ///
    /// Not needed for reading objects, only for sending them and for `OUT` parameters.
    pub async fn object_type(&self, name: &str) -> Result<ObjectType> {
        self.ready().await?.object_type(name).await
    }
}

const TYPES: &str = "SELECT owner, NULL, type_name, type_oid, typecode, (
            SELECT MAX(version#) FROM all_type_versions v
            WHERE v.owner = t.owner AND v.type_name = t.type_name
        ), final, supertype_owner, supertype_name
    FROM all_types t
    WHERE owner = NVL(:schema, SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA'))
        AND type_name = :name AND :package IS NULL";

/// What a name without a schema stands for, if somebody gave it to something else. These are three
/// questions instead of one, as version 11 takes minutes for one with everything in it.
const SYNONYMS: &str = "SELECT table_owner, table_name FROM all_synonyms
    WHERE synonym_name = :name AND db_link IS NULL
        AND owner IN (SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA'), 'PUBLIC')
    ORDER BY CASE owner WHEN 'PUBLIC' THEN 1 ELSE 0 END";

/// The same for those of packages, which the server only tells about since 12.1.
const PACKAGE_TYPES: &str =
    "SELECT owner, package_name, type_name, type_oid, typecode, 1, 'YES', NULL, NULL
    FROM all_plsql_types
    WHERE owner = NVL(:schema, SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA'))
        AND package_name = :package AND type_name = :name";

/// The number that the server knows a type by, in what comes with an object.
fn id_of(image: &Image) -> &[u8] {
    image.id.get(4..20).unwrap_or(&image.id)
}

/// The parts of a name between its points, in upper case unless they are in quotes, as in SQL.
fn name_parts(name: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut is_quoted = false;
    for letter in name.chars() {
        match letter {
            '"' => is_quoted = !is_quoted,
            '.' if !is_quoted => parts.push(String::new()),
            letter => {
                let part = parts.last_mut().expect("it begins with one");
                if is_quoted { part.push(letter) } else { part.extend(letter.to_uppercase()) }
            }
        }
    }
    parts
}

/// A name from the database, as SQL needs it.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

impl Inner {
    pub(super) async fn object_type(&mut self, name: &str) -> Result<ObjectType> {
        if let Some(ty) = self.types.get(name) {
            return Ok(ty.clone());
        }
        // A type may have others in it, and asking for them reads rows, which may have objects.
        let ty = Box::pin(self.find_type(name)).await?;
        self.types.insert(name.to_owned(), ty.clone());
        Ok(ty)
    }

    async fn rows_of(&mut self, sql: &str, params: Named) -> Result<Vec<Row>> {
        let mut result = self.execute(sql, vec![params.given()], false).await?;
        let mut rows = std::mem::take(&mut result.rows);
        while result.has_more_rows {
            result = self.fetch_more(&result, result.next_fetch).await?;
            rows.append(&mut result.rows);
        }
        Ok(rows)
    }

    async fn find_type(&mut self, asked: &str) -> Result<ObjectType> {
        let parts = name_parts(asked);
        let parts: Vec<_> = parts.iter().map(|part| Some(&**part)).collect();
        // Two parts can be a schema or a package in front.
        let meanings = match parts[..] {
            [name] => vec![(None, None, name)],
            [first, name] => vec![(first, None, name), (None, first, name)],
            [schema, package, name] => vec![(schema, package, name)],
            _ => Vec::new(),
        };
        for (schema, package, name) in meanings {
            if package.is_some() && !self.caps.since_12_1() {
                continue;
            }
            let sql = if package.is_some() { PACKAGE_TYPES } else { TYPES };
            let params = crate::params! { schema: schema, package: package, name: name };
            let rows = self.rows_of(sql, params).await?;
            if let Some(row) = rows.first() {
                return self.describe_type(row).await;
            }
            if schema.is_some() || package.is_some() {
                continue;
            }
            for row in self.rows_of(SYNONYMS, crate::params! { name: name }).await? {
                let (schema, name) = row.read::<(String, String)>()?;
                let params = crate::params! { schema: schema, package: None::<&str>, name: name };
                if let Some(row) = self.rows_of(TYPES, params).await?.first() {
                    return self.describe_type(row).await;
                }
            }
        }
        Err(Error::Data(format!("there is no type `{asked}` that this user may see")))
    }

    async fn describe_type(&mut self, row: &Row) -> Result<ObjectType> {
        type Text = Option<String>;
        type Found = (String, Text, String, Vec<u8>, String, Option<u32>, String, Text, Text);
        let (schema, package, name, id, code, version, is_final, above_schema, above) =
            row.read::<Found>()?;
        let above = match above_schema.zip(above) {
            Some((schema, name)) => {
                let name = format!("{}.{}", quoted(&schema), quoted(&name));
                Some(self.object_type(&name).await?)
            }
            None => None,
        };
        let full = [Some(&schema), package.as_ref(), Some(&name)];
        let full = full.into_iter().flatten().cloned().collect::<Vec<_>>().join(".");
        let params = || {
            crate::params! { schema: &*schema, package: package.as_deref(), name: &*name }
        };
        let is_collection = code == "COLLECTION";
        let sql = match (is_collection, package.is_some()) {
            (false, false) => {
                "SELECT attr_name, attr_type_owner, NULL, attr_type_name, attr_type_mod
                 FROM all_type_attrs WHERE owner = :schema AND type_name = :name
                     AND :package IS NULL ORDER BY attr_no"
            }
            (false, true) => {
                "SELECT attr_name, attr_type_owner, attr_type_package, attr_type_name, attr_type_mod
                 FROM all_plsql_type_attrs WHERE owner = :schema AND type_name = :name
                     AND package_name = :package ORDER BY attr_no"
            }
            (true, false) => {
                "SELECT coll_type, elem_type_owner, NULL, elem_type_name, elem_type_mod
                 FROM all_coll_types WHERE owner = :schema AND type_name = :name
                     AND :package IS NULL"
            }
            (true, true) => {
                "SELECT coll_type, elem_type_owner, elem_type_package, elem_type_name, elem_type_mod
                 FROM all_plsql_coll_types WHERE owner = :schema AND type_name = :name
                     AND package_name = :package"
            }
        };
        let mut parts = Vec::new();
        for row in self.rows_of(sql, params()).await? {
            type Part = (String, Option<String>, Option<String>, String, Option<String>);
            let (name, schema, package, ty, how) = row.read::<Part>()?;
            let kind = match how {
                // The address of another object.
                Some(how) => Err(Error::Data(format!("the type {how} {ty} can't be read"))),
                None => self.kind(schema, package, &ty).await,
            };
            let place = if is_collection { full.clone() } else { format!("{full}.{name}") };
            let kind = kind.map_err(|e| Error::Data(format!("{place}: {e}")))?;
            parts.push(Attribute { name, kind });
        }
        let shape = match (is_collection, parts.pop()) {
            (true, None) => return Err(Error::Data(format!("{full} is a collection of nothing"))),
            // Its name is what kind of collection it is.
            (true, Some(Attribute { name, kind })) if name == "PL/SQL INDEX TABLE" => {
                Shape::Map(kind)
            }
            (true, Some(Attribute { kind, .. })) => Shape::List(kind),
            (false, last) => {
                parts.extend(last);
                Shape::Object(parts)
            }
        };
        Ok(ObjectType::new(full, id, version.unwrap_or(1), shape, above, is_final == "YES"))
    }

    async fn kind(
        &mut self,
        schema: Option<String>,
        package: Option<String>,
        name: &str,
    ) -> Result<Kind> {
        if let Some(schema) = schema {
            let parts = [Some(schema), package, Some(name.to_owned())];
            let parts: Vec<_> = parts.iter().flatten().map(|part| quoted(part)).collect();
            return self.object_type(&parts.join(".")).await.map(Kind::Object);
        }
        plain(name, self.caps.national_utf16).ok_or_else(|| {
            Error::Data(format!("the type {name} can't be read as a part of others"))
        })
    }

    /// Reads the objects of an answer.
    pub(super) async fn read_objects(&mut self, reply: &mut Reply) -> Result<()> {
        for (index, image) in std::mem::take(&mut reply.page.images) {
            // Which column that was isn't known, but the object itself says what it is.
            reply.page.others[index] = self.read_object(&image, None).await?;
        }
        for (place, index, image) in std::mem::take(&mut reply.images) {
            let ty = reply.place_type(place);
            reply.outputs[place][index] = self.read_object(&image, ty).await?;
        }
        Ok(())
    }

    async fn read_object(&mut self, image: &Image, expected: Option<ObjectType>) -> Result<Value> {
        let id = id_of(image);
        if id == XML {
            let value = image.read_xml()?;
            return match &value {
                Value::Lob(lob) => self.read_lob(lob).await,
                _ => Ok(value),
            };
        }
        let ty = match expected.filter(|ty| ty.id() == id) {
            Some(ty) => ty,
            None => self.type_by_id(id).await?,
        };
        let zone = if ty.has_local_times() { Box::pin(self.database_zone()).await? } else { 0 };
        loop {
            match image.read(&ty, zone, &self.types)? {
                Ok(object) => return Ok(Value::Object(object)),
                Err(id) => self.type_by_id(&id).await?,
            };
        }
    }

    async fn type_by_id(&mut self, id: &[u8]) -> Result<ObjectType> {
        if let Some(ty) = self.types.values().find(|ty| ty.id() == id) {
            return Ok(ty.clone());
        }
        let sql = "SELECT owner, type_name FROM all_types WHERE type_oid = :id";
        let rows = Box::pin(self.rows_of(sql, crate::params! { id: id })).await?;
        let Some(row) = rows.first() else {
            let message = "an object of a type that this user may not see";
            return Err(Error::Data(message.to_owned()));
        };
        let (schema, name) = row.read::<(String, String)>()?;
        self.object_type(&format!("{}.{}", quoted(&schema), quoted(&name))).await
    }
}

/// The id of `XMLTYPE`, the same everywhere.
const XML: &[u8] = &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 1, 0];

fn plain(name: &str, national_utf16: bool) -> Option<Kind> {
    use OracleType::*;

    // Without a precision: `TIMESTAMP(6) WITH TIME ZONE`.
    let mut short = name.to_owned();
    while let Some((start, end)) = short.find('(').zip(short.find(')')) {
        short.replace_range(start..=end, "");
    }
    let is_national = short.starts_with('N') && short != "NUMBER";
    let ty = match short.as_str() {
        "NUMBER" | "FLOAT" | "INTEGER" | "SMALLINT" | "REAL" | "DOUBLE PRECISION" | "DECIMAL" => {
            Number
        }
        "VARCHAR2" | "VARCHAR" | "NVARCHAR2" => Varchar,
        "CHAR" | "NCHAR" => Char,
        "RAW" => Raw,
        "DATE" => Date,
        "TIMESTAMP" => Timestamp,
        "TIMESTAMP WITH TIME ZONE" | "TIMESTAMP WITH TZ" => TimestampTz,
        "TIMESTAMP WITH LOCAL TIME ZONE" | "TIMESTAMP WITH LOCAL TZ" => TimestampLtz,
        "INTERVAL DAY TO SECOND" => IntervalDs,
        "INTERVAL YEAR TO MONTH" => IntervalYm,
        "BINARY_FLOAT" => BinaryFloat,
        "BINARY_DOUBLE" => BinaryDouble,
        "BINARY_INTEGER" | "PLS_INTEGER" | "PL/SQL BINARY INTEGER" | "PL/SQL PLS INTEGER" => {
            BinaryInteger
        }
        "BOOLEAN" | "PL/SQL BOOLEAN" => Boolean,
        "CLOB" | "NCLOB" => Clob,
        "BLOB" => Blob,
        "BFILE" | "BINARY FILE LOB" => Bfile,
        _ => return None,
    };
    Some(Kind::Plain { ty, wide: is_national && national_utf16 })
}
