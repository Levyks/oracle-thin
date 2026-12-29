use std::borrow::Cow;

use crate::error::{Error, Result};
use crate::statement::Parsed;
use crate::value::Value;

/// The parameters of a statement: `()` for none, a tuple, [`params!`](crate::params), or a list of
/// values.
///
/// ```
/// # use oracle_thin::{Connection, Result, Value, params};
/// # async fn run(connection: Connection) -> Result<()> {
/// // `:1`, `:2` and so on, or names, which count in the order they first appear.
/// connection.query("SELECT * FROM meters WHERE site = :1 AND id > :2", ("north", 5)).await?;
/// // By name, in any order.
/// let sql = "SELECT * FROM meters WHERE site = :site AND id > :id";
/// connection.query(sql, params! { id: 5, site: "north" }).await?;
/// // As many as there are.
/// let sites: Vec<Value> = vec!["north".into(), "south".into()];
/// connection.query("SELECT * FROM meters WHERE site IN (:1, :2)", &sites).await?;
/// # Ok(())
/// # }
/// ```
pub trait Params<'a> {
    #[doc(hidden)]
    fn given(self) -> Given<'a>;
}

#[doc(hidden)]
#[derive(Debug)]
pub enum Given<'a> {
    Places(Cow<'a, [Value]>),
    Names(Named),
}

/// Parameters by name, which [`params!`](crate::params) makes. It can be made from pairs of names
/// and values too, for statements that are put together while the program runs.
///
/// ```
/// use oracle_thin::{Named, Value};
///
/// let mut params = Named::default();
/// params.push("site", "north");
/// params.push("limit", 10);
/// ```
#[derive(Clone, Debug, Default)]
pub struct Named(Vec<(String, Value)>);

impl Named {
    pub fn push(&mut self, name: impl Into<String>, value: impl Into<Value>) {
        self.0.push((name.into(), value.into()));
    }
}

impl Named {
    pub(crate) fn into_pairs(self) -> Vec<(String, Value)> {
        self.0
    }
}

impl<N: Into<String>, V: Into<Value>> FromIterator<(N, V)> for Named {
    fn from_iter<I: IntoIterator<Item = (N, V)>>(pairs: I) -> Self {
        Named(pairs.into_iter().map(|(name, value)| (name.into(), value.into())).collect())
    }
}

impl<'a> Given<'a> {
    /// The values in the order of the statement's parameters.
    pub(crate) fn into_places(self, parsed: &Parsed) -> Result<Cow<'a, [Value]>> {
        let named = match self {
            Given::Places(values) => return Ok(values),
            Given::Names(Named(named)) => named,
        };
        let mut places: Vec<Option<Value>> = vec![None; parsed.params];
        for (name, value) in named {
            let index = parsed.names.get(name.trim_start_matches(':').to_uppercase().as_str());
            let place = index.and_then(|index| places.get_mut(*index));
            let place = place
                .ok_or_else(|| Error::Data(format!("the statement has no parameter `:{name}`")))?;
            if place.replace(value).is_some() {
                return Err(Error::Data(format!("the parameter `:{name}` has two values")));
            }
        }
        if let Some(missing) = places.iter().position(Option::is_none) {
            let name = parsed.names.iter().find(|(_, index)| **index == missing);
            let name = name.map_or_else(|| (missing + 1).to_string(), |(name, _)| name.clone());
            return Err(Error::Data(format!("the parameter `:{name}` has no value")));
        }
        Ok(places.into_iter().flatten().collect())
    }
}

impl<'a> Params<'a> for () {
    fn given(self) -> Given<'a> {
        Given::Places(Cow::Borrowed(&[]))
    }
}

impl<'a> Params<'a> for Named {
    fn given(self) -> Given<'a> {
        Given::Names(self)
    }
}

impl<'a> Params<'a> for &'a [Value] {
    fn given(self) -> Given<'a> {
        Given::Places(Cow::Borrowed(self))
    }
}

impl<'a> Params<'a> for &'a Vec<Value> {
    fn given(self) -> Given<'a> {
        Given::Places(Cow::Borrowed(self))
    }
}

impl<'a, const N: usize> Params<'a> for &'a [Value; N] {
    fn given(self) -> Given<'a> {
        Given::Places(Cow::Borrowed(self))
    }
}

impl<'a> Params<'a> for Vec<Value> {
    fn given(self) -> Given<'a> {
        Given::Places(Cow::Owned(self))
    }
}

impl<'a, const N: usize> Params<'a> for [Value; N] {
    fn given(self) -> Given<'a> {
        Given::Places(Cow::Owned(self.into()))
    }
}

macro_rules! tuples {
    ($($($t:ident $v:ident)+;)*) => { $(
        impl<'a, $($t: Into<Value>),+> Params<'a> for ($($t,)+) {
            fn given(self) -> Given<'a> {
                let ($($v,)+) = self;
                Given::Places(Cow::Owned(vec![$($v.into()),+]))
            }
        }
    )* };
}
tuples! {
    A a;
    A a B b;
    A a B b C c;
    A a B b C c D d;
    A a B b C c D d E e;
    A a B b C c D d E e F f;
    A a B b C c D d E e F f G g;
    A a B b C c D d E e F f G g H h;
    A a B b C c D d E e F f G g H h I i;
    A a B b C c D d E e F f G g H h I i J j;
    A a B b C c D d E e F f G g H h I i J j K k;
    A a B b C c D d E e F f G g H h I i J j K k L l;
}

/// Makes the parameters of a statement out of values of different types: in their order, or by
/// name. For up to 12 in their order, a tuple does the same.
///
/// ```
/// use oracle_thin::params;
///
/// let name: Option<&str> = None;
/// let in_order = params![7, "north", name, 1.5];
/// let by_name = params! { id: 7, site: "north", name: name };
/// ```
#[macro_export]
macro_rules! params {
    () => {
        ()
    };
    ($($name:ident : $value:expr),+ $(,)?) => {{
        let mut named = $crate::Named::default();
        $(named.push(stringify!($name), $value);)+
        named
    }};
    ($($value:expr),+ $(,)?) => {
        [$($crate::Value::from($value)),+]
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statement::parse;

    #[test]
    fn names() {
        let place = |sql: &str, params: Named| {
            let values = params.given().into_places(&parse(sql));
            values.map(|v| v.iter().map(|v| v.as_i64().unwrap()).collect::<Vec<_>>())
        };
        let sql = "SELECT :b, :a, :B FROM dual";
        assert_eq!(place(sql, params! { a: 1, b: 2 }).unwrap(), [2, 1]);
        let error = |sql, params| place(sql, params).unwrap_err().to_string();
        assert!(error(sql, params! { a: 1 }).contains("`:B` has no value"));
        assert!(error(sql, params! { a: 1, b: 2, c: 3 }).contains("no parameter `:c`"));
        assert!(error(sql, params! { a: 1, b: 2, A: 3 }).contains("`:A` has two values"));
        let numbers: Named = [(":2", 20), ("1", 10)].into_iter().collect();
        assert_eq!(place("SELECT :1, :2 FROM dual", numbers).unwrap(), [10, 20]);
        assert!(params![].given().into_places(&parse("SELECT 1 FROM dual")).unwrap().is_empty());
    }
}
