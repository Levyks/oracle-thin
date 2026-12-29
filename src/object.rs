//! Types that somebody made with `CREATE TYPE` or in a package, and values of them.

use std::collections::HashMap;
use std::sync::Arc;

use crate::buffer::Input;
use crate::convert::FromValue;
use crate::date::DateTime;
use crate::error::{Error, Result};
use crate::lob::Lob;
use crate::number::Number;
use crate::reply::utf16;
use crate::request::{float_bytes, float32_bytes};
use crate::row::ValueRef;
use crate::value::{OracleType, Value};

/// A type that was made with `CREATE TYPE`, or that a package has: an object or record with
/// attributes, or a collection. [`Connection::object_type`](crate::Connection::object_type) finds
/// one by its name.
#[derive(Clone)]
pub struct ObjectType(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    name: String,
    /// What the server calls it.
    id: Vec<u8>,
    version: u32,
    shape: Shape,
    /// The type that this one has more than, with `UNDER`.
    above: Option<ObjectType>,
    /// No other type is under it.
    is_final: bool,
}

#[derive(Debug)]
pub(crate) enum Shape {
    Object(Vec<Attribute>),
    /// A nested table or a `VARRAY`.
    List(Kind),
    /// `TABLE OF ... INDEX BY PLS_INTEGER`.
    Map(Kind),
}

#[derive(Debug)]
pub(crate) struct Attribute {
    pub name: String,
    pub kind: Kind,
}

/// The type of an attribute, or of what a collection has.
#[derive(Clone, Debug)]
pub(crate) enum Kind {
    Plain {
        ty: OracleType,
        /// Its text is in the character set for `NCHAR`, if that is UTF-16.
        wide: bool,
    },
    Object(ObjectType),
}

impl std::fmt::Debug for ObjectType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ObjectType").field(&self.0.name).finish()
    }
}

impl PartialEq for ObjectType {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id && self.0.version == other.0.version
    }
}
impl Eq for ObjectType {}

impl ObjectType {
    pub(crate) fn new(
        name: String,
        id: Vec<u8>,
        version: u32,
        shape: Shape,
        above: Option<ObjectType>,
        is_final: bool,
    ) -> Self {
        ObjectType(Arc::new(Inner { name, id, version, shape, above, is_final }))
    }

    /// Whether an object of it can be where one of the other is needed.
    fn is_a(&self, other: &ObjectType) -> bool {
        self == other || self.0.above.as_ref().is_some_and(|above| above.is_a(other))
    }

    /// Whether it is a piece of its own inside of another object or a collection. Otherwise its
    /// attributes are among those of the other one.
    fn is_apart(&self, in_collection: bool) -> bool {
        in_collection || self.is_collection() || !self.0.is_final
    }

    /// With its schema, such as `LAB.ADDRESS`, and its package if it has one.
    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub(crate) fn id(&self) -> &[u8] {
        &self.0.id
    }

    pub(crate) fn version(&self) -> u32 {
        self.0.version
    }

    /// Whether something in it is in the zone of the database.
    pub(crate) fn has_local_times(&self) -> bool {
        let is = |kind: &Kind| match kind {
            Kind::Plain { ty, .. } => *ty == OracleType::TimestampLtz,
            Kind::Object(ty) => ty.has_local_times(),
        };
        match &self.0.shape {
            Shape::Object(attributes) => attributes.iter().any(|attribute| is(&attribute.kind)),
            Shape::List(kind) | Shape::Map(kind) => is(kind),
        }
    }

    fn is_collection(&self) -> bool {
        !matches!(self.0.shape, Shape::Object(_))
    }

    /// The names of the attributes, in upper case unless the type has them in quotes. None for a
    /// collection.
    pub fn attributes(&self) -> impl Iterator<Item = &str> {
        let attributes = if let Shape::Object(all) = &self.0.shape { &all[..] } else { &[] };
        attributes.iter().map(|attribute| &*attribute.name)
    }

    /// The type of an attribute that is an object or a collection itself, for making one.
    pub fn attribute_type(&self, name: &str) -> Option<&ObjectType> {
        let Shape::Object(attributes) = &self.0.shape else { return None };
        match &attributes[find(attributes, name)?].kind {
            Kind::Object(ty) => Some(ty),
            Kind::Plain { .. } => None,
        }
    }

    /// The type of what a collection has, if that is an object or a collection itself.
    pub fn item_type(&self) -> Option<&ObjectType> {
        match &self.0.shape {
            Shape::List(Kind::Object(ty)) | Shape::Map(Kind::Object(ty)) => Some(ty),
            _ => None,
        }
    }

    /// Makes an object out of the values of its attributes. Those that aren't given are NULL.
    ///
    /// ```no_run
    /// # async fn run(connection: oracle_thin::Connection) -> oracle_thin::Result<()> {
    /// use oracle_thin::params;
    ///
    /// let address = connection.object_type("lab.address").await?;
    /// let home = address.object(params! { street: "Main St", number: 7 })?;
    /// connection.execute("INSERT INTO people (id, home) VALUES (:1, :2)", (1, home)).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn object(&self, values: crate::Named) -> Result<Object> {
        let Shape::Object(attributes) = &self.0.shape else {
            return Err(Error::Data(format!("{} is a collection", self.name())));
        };
        let mut all = vec![Value::Null; attributes.len()];
        for (name, value) in values.into_pairs() {
            let missing = || Error::Data(format!("{} has no attribute `{name}`", self.name()));
            all[find(attributes, &name).ok_or_else(missing)?] = value;
        }
        self.checked(Object { ty: self.clone(), values: all, keys: Vec::new() })
    }

    /// Makes a nested table or a `VARRAY`.
    pub fn list(&self, values: impl IntoIterator<Item = impl Into<Value>>) -> Result<Object> {
        if !matches!(self.0.shape, Shape::List(_)) {
            return Err(Error::Data(format!("{} isn't a nested table or VARRAY", self.name())));
        }
        let values = values.into_iter().map(Into::into).collect();
        self.checked(Object { ty: self.clone(), values, keys: Vec::new() })
    }

    /// Makes a `TABLE OF ... INDEX BY PLS_INTEGER`, which only PL/SQL has.
    pub fn map(&self, values: impl IntoIterator<Item = (i32, impl Into<Value>)>) -> Result<Object> {
        if !matches!(self.0.shape, Shape::Map(_)) {
            return Err(Error::Data(format!("{} has no keys", self.name())));
        }
        let (keys, values) = values.into_iter().map(|(key, value)| (key, value.into())).unzip();
        self.checked(Object { ty: self.clone(), values, keys })
    }

    /// So that a value of the wrong type is an error here, and not when it is sent.
    fn checked(&self, object: Object) -> Result<Object> {
        object.to_image()?;
        Ok(object)
    }

    fn kind(&self, index: usize) -> &Kind {
        match &self.0.shape {
            Shape::Object(attributes) => &attributes[index].kind,
            Shape::List(kind) | Shape::Map(kind) => kind,
        }
    }
}

fn find(attributes: &[Attribute], name: &str) -> Option<usize> {
    let exact = attributes.iter().position(|a| a.name == name);
    exact.or_else(|| attributes.iter().position(|a| a.name.eq_ignore_ascii_case(name)))
}

/// An object, a record or a collection. An [`ObjectType`] makes them.
#[derive(Clone, Debug)]
pub struct Object {
    ty: ObjectType,
    /// Those of the attributes, or what a collection has.
    values: Vec<Value>,
    /// Those of a map.
    keys: Vec<i32>,
}

impl Object {
    pub fn ty(&self) -> &ObjectType {
        &self.ty
    }

    /// Reads an attribute, in the same way as [`Row::get`](crate::Row::get).
    pub fn get<'r, T: FromValue<'r>>(&'r self, name: &str) -> Result<T> {
        let Shape::Object(attributes) = &self.ty.0.shape else {
            return Err(Error::Data(format!("{} is a collection", self.ty.name())));
        };
        let missing = || Error::Data(format!("{} has no attribute `{name}`", self.ty.name()));
        read(&self.values[find(attributes, name).ok_or_else(missing)?], name)
    }

    /// Reads what a collection has.
    pub fn items<'r, T: FromValue<'r>>(&'r self) -> Result<Vec<T>> {
        if !self.ty.is_collection() {
            return Err(Error::Data(format!("{} isn't a collection", self.ty.name())));
        }
        self.values.iter().map(|value| read(value, "an item")).collect()
    }

    /// The same with the keys that they have in a `TABLE OF ... INDEX BY PLS_INTEGER`.
    pub fn entries<'r, T: FromValue<'r>>(&'r self) -> Result<Vec<(i32, T)>> {
        if !matches!(self.ty.0.shape, Shape::Map(_)) {
            return Err(Error::Data(format!("{} has no keys", self.ty.name())));
        }
        Ok(self.keys.iter().copied().zip(self.items()?).collect())
    }

    pub(crate) fn to_image(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        // One of a type under another has to say so, wherever it goes, as the server may put it as it
        // is into a place for the other type.
        let kind = match (self.ty.is_collection(), &self.ty.0.above) {
            (true, _) => COLLECTION,
            (false, None) => NO_PREFIX,
            (false, Some(_)) => 0,
        };
        out.extend([VERSION_81 | kind, IMAGE_VERSION, LONG]);
        let size = out.len();
        out.extend([0; 4]);
        match kind {
            // A prefix of one byte, which says nothing.
            COLLECTION => out.extend([1, 1]),
            0 => {
                out.extend([1 + self.ty.id().len() as u8, SUBTYPE]);
                out.extend(self.ty.id());
            }
            _ => {}
        }
        self.write_body(&mut out)?;
        let length = length32(out.len())?;
        out[size..size + 4].copy_from_slice(&length);
        Ok(out)
    }

    fn write_body(&self, out: &mut Vec<u8>) -> Result<()> {
        let in_collection = self.ty.is_collection();
        if in_collection {
            out.push(if self.keys.is_empty() { 0 } else { WITH_KEYS });
            write_length(out, self.values.len())?;
        }
        for (index, value) in self.values.iter().enumerate() {
            if let Some(key) = self.keys.get(index) {
                out.extend(key.to_be_bytes());
            }
            match self.ty.kind(index) {
                Kind::Plain { ty, wide } => write_plain(out, value, *ty, *wide)?,
                Kind::Object(ty) => match value {
                    Value::Object(object) if object.ty.is_a(ty) => {
                        if ty.is_apart(in_collection) {
                            let image = object.to_image()?;
                            write_length(out, image.len())?;
                            out.extend(image);
                        } else {
                            object.write_body(out)?;
                        }
                    }
                    value if value.is_null() => {
                        // With the other one, a server reads on until its end, or never stops.
                        let null = if ty.is_apart(in_collection) { NULL } else { NO_OBJECT };
                        out.push(null);
                    }
                    other => {
                        let message = format!("{} is needed there, and not {other:?}", ty.name());
                        return Err(Error::Data(message));
                    }
                },
            }
        }
        Ok(())
    }
}

fn read<'r, T: FromValue<'r>>(value: &'r Value, name: &str) -> Result<T> {
    let read = if value.is_null() { T::null() } else { T::from_value(value.into()) };
    read.ok_or_else(|| {
        let what = std::any::type_name::<T>();
        Error::Data(if value.is_null() {
            format!("`{name}` is NULL, so it can only be read as an Option<{what}>")
        } else {
            format!("`{name}` can't be read as {what}")
        })
    })
}

// What the bytes of an object start with.
const VERSION_81: u8 = 0x80;
const COLLECTION: u8 = 0x08;
const NO_PREFIX: u8 = 0x04;
/// It is in a LOB.
const ELSEWHERE: u8 = 0x10;
const IMAGE_VERSION: u8 = 1;
const WITH_KEYS: u8 = 0x10;
/// Comes before the id of the type that an object really is.
const SUBTYPE: u8 = 5;
/// Before a length of four bytes.
const LONG: u8 = 254;
const NULL: u8 = 255;
/// An attribute that is an object, and NULL as a whole.
const NO_OBJECT: u8 = 253;

fn length32(length: usize) -> Result<[u8; 4]> {
    let length =
        u32::try_from(length).map_err(|_| Error::Data("an object is too large".to_owned()));
    length.map(u32::to_be_bytes)
}

fn write_length(out: &mut Vec<u8>, length: usize) -> Result<()> {
    const MOST_SHORT: usize = 245;
    if length <= MOST_SHORT {
        out.push(length as u8);
    } else {
        out.push(LONG);
        out.extend(length32(length)?);
    }
    Ok(())
}

fn write_plain(out: &mut Vec<u8>, value: &Value, ty: OracleType, wide: bool) -> Result<()> {
    use OracleType::*;

    let bad = || Error::Data(format!("a {ty:?} is needed there, and not {value:?}"));
    let zoneless = |at: &DateTime| {
        at.check()?;
        if at.zone.is_some() { Err(bad()) } else { Ok(at.date_bytes().to_vec()) }
    };
    let whole = |value: ValueRef<'_>| i32::try_from(value.as_i64()?).ok();
    let bytes = match (ty, value) {
        (_, value) if value.is_null() => {
            out.push(NULL);
            return Ok(());
        }
        (Varchar | Char, Value::String(text)) if wide => {
            text.encode_utf16().flat_map(u16::to_be_bytes).collect()
        }
        (Varchar | Char, Value::String(text)) => text.as_bytes().to_vec(),
        (Raw, Value::Bytes(bytes)) => bytes.clone(),
        (Number, Value::Number(number)) => number.as_bytes().to_vec(),
        (Number, Value::Integer(number)) => crate::Number::from(*number).as_bytes().to_vec(),
        (BinaryInteger, value) => whole(value.into()).ok_or_else(bad)?.to_be_bytes().to_vec(),
        (Boolean, Value::Boolean(is)) => i32::from(*is).to_be_bytes().to_vec(),
        (BinaryDouble, Value::Float(number)) => float_bytes(*number).to_vec(),
        (BinaryFloat, Value::Float(number)) => float32_bytes(*number as f32).to_vec(),
        (Date, Value::Date(at) | Value::Timestamp(at)) if at.nanosecond == 0 => zoneless(at)?,
        (Timestamp, Value::Date(at) | Value::Timestamp(at)) => {
            [&zoneless(at)?[..], &at.nanosecond.to_be_bytes()].concat()
        }
        (TimestampTz, Value::Timestamp(at)) if at.zone.is_some() => {
            at.check()?;
            [&at.date_bytes()[..], &at.nanosecond.to_be_bytes(), &at.zone_bytes()].concat()
        }
        (IntervalDs, Value::Interval(interval)) => interval.to_bytes()?.to_vec(),
        (IntervalYm, Value::YearMonth(interval)) => interval.to_bytes()?.to_vec(),
        (Clob | Blob | Bfile, Value::Lob(lob)) if lob.ty == ty => lob.locator.to_vec(),
        _ => return Err(bad()),
    };
    if bytes.is_empty() {
        out.push(NULL);
        return Ok(());
    }
    write_length(out, bytes.len())?;
    out.extend(bytes);
    Ok(())
}

/// An object as it arrived. Reading it needs its type, which the server has to be asked for.
#[derive(Clone, Debug)]
pub(crate) struct Image {
    /// Of the type that it really is, which may have more attributes than the one of its column.
    pub id: Vec<u8>,
    pub bytes: Vec<u8>,
}

/// What an image is read with.
struct Reader<'a> {
    input: &'a mut Input,
    /// See [`Image::read`].
    zone: i16,
    known: &'a HashMap<String, ObjectType>,
    unknown: &'a mut Option<Vec<u8>>,
}

/// Something wrong with the bytes, which are here as a whole.
fn cut(e: Error) -> Error {
    match e {
        Error::Incomplete => Error::Data("an object that is cut off".to_owned()),
        e => e,
    }
}

impl Image {
    /// `zone` is how many minutes the zone of the database is ahead of UTC. A place for some type
    /// can have an object of one below it, so `known` are the types that were asked for. The other
    /// `Err` is the id of one more that is needed.
    pub fn read(
        &self,
        ty: &ObjectType,
        zone: i16,
        known: &HashMap<String, ObjectType>,
    ) -> Result<Result<Object, Vec<u8>>> {
        let mut input = Input::new(self.bytes.clone());
        let mut unknown = None;
        let mut reader = Reader { input: &mut input, zone, known, unknown: &mut unknown };
        let object = reader.image(ty).map_err(cut);
        match unknown {
            Some(id) => Ok(Err(id)),
            None => object.map(Ok),
        }
    }

    /// The text of an `XMLTYPE`, or the `CLOB` that has it.
    pub fn read_xml(&self) -> Result<Value> {
        const SKIPS: u32 = 0x10_0000;
        const TEXT: u32 = 4;
        const LOB: u32 = 1;
        let mut input = Input::new(self.bytes.clone());
        let known = HashMap::new();
        let mut reader = Reader { input: &mut input, zone: 0, known: &known, unknown: &mut None };
        let result = (|| {
            reader.header()?;
            reader.input.skip(1)?;
            let flags = reader.input.u32()?;
            if flags & SKIPS != 0 {
                reader.input.skip(4)?;
            }
            let left = reader.input.left();
            let rest = reader.input.take(left)?.to_vec();
            if flags & TEXT != 0 {
                return crate::buffer::text(rest).map(Value::String);
            }
            if flags & LOB != 0 {
                let locator = rest.into();
                return Ok(Value::Lob(Lob { locator, ty: OracleType::Clob, size: None }));
            }
            Err(Error::Data(
                "an XMLTYPE that is stored in a way this driver doesn't know".to_owned(),
            ))
        })();
        result.map_err(cut)
    }
}

impl Reader<'_> {
    fn length(&mut self) -> Result<usize> {
        match self.input.u8()? {
            LONG => self.input.u32().map(|length| length as usize),
            length => Ok(length.into()),
        }
    }

    /// Returns what comes before the values, which may say what type it really is.
    fn header(&mut self) -> Result<Vec<u8>> {
        let flags = self.input.u8()?;
        self.input.skip(1)?;
        self.length()?;
        if flags & ELSEWHERE != 0 {
            return Err(Error::Data("an object that is so large that it is in a LOB".to_owned()));
        }
        if flags & NO_PREFIX != 0 {
            return Ok(Vec::new());
        }
        let length = self.length()?;
        self.input.take(length).map(<[u8]>::to_vec)
    }

    fn image(&mut self, ty: &ObjectType) -> Result<Object> {
        let prefix = self.header()?;
        let mut ty = ty;
        if !ty.is_collection()
            && let Some(id) = prefix.strip_prefix(&[SUBTYPE])
            && id != ty.id()
        {
            let Some(known) = self.known.values().find(|known| known.id() == id) else {
                *self.unknown = Some(id.to_vec());
                return Err(Error::Incomplete);
            };
            ty = known;
        }
        let object = self.body(ty)?;
        if self.input.left() > 0 {
            // It would be read as something that it isn't.
            let message = format!("an object that isn't what {} says", ty.name());
            return Err(Error::Data(message));
        }
        Ok(object)
    }

    fn body(&mut self, ty: &ObjectType) -> Result<Object> {
        let (mut values, mut keys) = (Vec::new(), Vec::new());
        match &ty.0.shape {
            Shape::Object(attributes) => {
                for attribute in attributes {
                    let value = self.value(&attribute.kind, false);
                    values.push(value.map_err(|e| match e {
                        Error::Data(problem) => {
                            Error::Data(format!("{}.{}: {problem}", ty.name(), attribute.name))
                        }
                        e => e,
                    })?);
                }
            }
            Shape::List(kind) | Shape::Map(kind) => {
                let has_keys = matches!(ty.0.shape, Shape::Map(_));
                self.input.skip(1)?;
                for _ in 0..self.length()? {
                    if has_keys {
                        keys.push(self.input.u32()?.cast_signed());
                    }
                    values.push(self.value(kind, true)?);
                }
            }
        }
        Ok(Object { ty: ty.clone(), values, keys })
    }

    fn value(&mut self, kind: &Kind, in_collection: bool) -> Result<Value> {
        let first = self.input.peek()?;
        let (ty, wide) = match kind {
            Kind::Plain { ty, wide } => (*ty, *wide),
            Kind::Object(ty) => {
                let is_apart = ty.is_apart(in_collection);
                if first == NO_OBJECT || is_apart && first == NULL {
                    self.input.skip(1)?;
                    return Ok(Value::Null);
                }
                if !is_apart {
                    return self.body(ty).map(Value::Object);
                }
                let length = self.length()?;
                let mut input = Input::new(self.input.take(length)?.to_vec());
                let mut reader = Reader {
                    input: &mut input,
                    zone: self.zone,
                    known: self.known,
                    unknown: self.unknown,
                };
                return reader.image(ty).map(Value::Object);
            }
        };
        if matches!(first, 0 | NULL) {
            self.input.skip(1)?;
            return Ok(Value::Null);
        }
        let length = self.length()?;
        let bytes = self.input.take(length)?;
        let four = || {
            let bytes = bytes.try_into();
            bytes
                .map(i32::from_be_bytes)
                .map_err(|_| Error::Data(format!("{bytes:?} isn't a {ty:?}")))
        };
        Ok(match ty {
            OracleType::Varchar | OracleType::Char if wide => Value::String(utf16(bytes)?),
            OracleType::BinaryInteger => Value::Number(Number::from(four()?)),
            OracleType::Boolean => Value::Boolean(four()? != 0),
            OracleType::Clob | OracleType::Blob | OracleType::Bfile => {
                Value::Lob(Lob { locator: bytes.into(), ty, size: None })
            }
            OracleType::TimestampLtz => {
                let mut at = DateTime::from_bytes(bytes, true)?;
                at.go_back(self.zone);
                Value::Timestamp(at)
            }
            _ => ValueRef::decode(ty, bytes)?.to_value(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params;

    fn made(name: &str, id: u8, shape: Shape, above: Option<ObjectType>, last: bool) -> ObjectType {
        ObjectType::new(name.to_owned(), vec![id; 16], 1, shape, above, last)
    }

    /// A type with everything in it that has a way of its own to be written.
    fn person() -> (ObjectType, HashMap<String, ObjectType>) {
        let plain = |ty| Kind::Plain { ty, wide: false };
        let attribute = |name: &str, kind| Attribute { name: name.to_owned(), kind };
        let shape = vec![attribute("AREA", plain(OracleType::Number))];
        let shape = made("SHAPE", 1, Shape::Object(shape), None, false);
        let rest = vec![
            attribute("AREA", plain(OracleType::Number)),
            attribute("LABEL", Kind::Plain { ty: OracleType::Varchar, wide: true }),
        ];
        let boxed = made("BOX", 2, Shape::Object(rest), Some(shape.clone()), true);
        let home = made(
            "HOME",
            3,
            Shape::Object(vec![attribute("STREET", plain(OracleType::Varchar))]),
            None,
            true,
        );
        let list = made("SHAPES", 4, Shape::List(Kind::Object(shape.clone())), None, true);
        let map = made("COUNTS", 5, Shape::Map(plain(OracleType::BinaryInteger)), None, true);
        let person = made(
            "PERSON",
            6,
            Shape::Object(vec![
                attribute("NAME", plain(OracleType::Varchar)),
                attribute("BORN", plain(OracleType::Date)),
                attribute("HOME", Kind::Object(home)),
                attribute("ONE", Kind::Object(shape.clone())),
                attribute("SHAPES", Kind::Object(list)),
                attribute("COUNTS", Kind::Object(map)),
                attribute("PAID", plain(OracleType::Boolean)),
            ]),
            None,
            true,
        );
        let known = [shape, boxed].into_iter().map(|ty| (ty.name().to_owned(), ty)).collect();
        (person, known)
    }

    fn full(person: &ObjectType, known: &HashMap<String, ObjectType>) -> Object {
        let part = |name: &str| person.attribute_type(name).unwrap();
        let shape = known["SHAPE"].object(params! { area: 5 }).unwrap();
        let boxed = known["BOX"].object(params! { area: 7, label: "é😀" }).unwrap();
        person
            .object(params! {
                name: "x".repeat(300),
                home: part("home").object(params! { street: "Main St" }).unwrap(),
                one: boxed.clone(),
                shapes: part("shapes").list([Some(shape), None, Some(boxed)]).unwrap(),
                counts: part("counts").map([(-5, 1), (7, -2)]).unwrap(),
                paid: true,
            })
            .unwrap()
    }

    #[test]
    fn there_and_back() {
        let (person, known) = person();
        let none = person.object(params! { paid: false }).unwrap();
        for object in [full(&person, &known), none] {
            let image = Image { id: Vec::new(), bytes: object.to_image().unwrap() };
            let back = image.read(&person, 0, &known).unwrap().unwrap();
            assert_eq!(
                format!("{back:?}").replace("Number", ""),
                format!("{object:?}").replace("Integer", "")
            );
        }
        // Without knowing the type below, it says which one is missing.
        let image = Image { id: Vec::new(), bytes: full(&person, &known).to_image().unwrap() };
        assert_eq!(image.read(&person, 0, &HashMap::new()).unwrap().unwrap_err(), [2; 16]);
    }

    /// Whatever the bytes are, reading them ends, and never asks for more of them.
    #[test]
    fn damaged_objects() {
        let (person, known) = person();
        let good = full(&person, &known).to_image().unwrap();
        for at in 0..good.len() {
            let cut = Image { id: Vec::new(), bytes: good[..at].to_vec() };
            assert!(matches!(cut.read(&person, 0, &known), Err(Error::Data(_))), "{at}");
            for byte in [0, 1, 5, 245, 253, 254, 255, good[at] ^ 1] {
                let mut bytes = good.clone();
                bytes[at] = byte;
                let image = Image { id: Vec::new(), bytes };
                let result = image.read(&person, 0, &known);
                assert!(!matches!(result, Err(Error::Incomplete)), "{at} {byte}");
                assert!(!matches!(image.read_xml(), Err(Error::Incomplete)));
            }
        }
    }
}
