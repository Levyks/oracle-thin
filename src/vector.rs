use crate::buffer::Input;
use crate::error::{Error, Result};
use crate::request::{float_bytes, float32_bytes, read_float};

/// A `VECTOR`, which Oracle has since version 23.
///
/// Most programs don't need it by name, as a `Vec<f32>`, `Vec<f64>` or `Vec<i8>` can be sent, and
/// read with [`Row::get`](crate::Row::get).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Vector {
    Float32(Vec<f32>),
    Float64(Vec<f64>),
    Int8(Vec<i8>),
    /// Each byte has eight dimensions.
    Binary(Vec<u8>),
    /// Only the values that aren't 0.
    Sparse {
        dimensions: u32,
        /// The places of the values, counted from 0.
        places: Vec<u32>,
        /// As many of them, in one of the first three ways.
        values: Box<Vector>,
    },
}

const FIRST: u8 = 0xdb;
/// It has room for its length, which nobody uses.
const NORM: u16 = 0x02 | 0x10;
const SPARSE: u16 = 0x20;

impl Vector {
    fn format(&self) -> u8 {
        match self {
            Vector::Float32(_) => 2,
            Vector::Float64(_) => 3,
            Vector::Int8(_) => 4,
            Vector::Binary(_) => 5,
            Vector::Sparse { values, .. } => values.format(),
        }
    }

    /// How many values it has.
    fn count(&self) -> usize {
        match self {
            Vector::Float32(values) => values.len(),
            Vector::Float64(values) => values.len(),
            Vector::Int8(values) => values.len(),
            Vector::Binary(values) => values.len() * 8,
            Vector::Sparse { values, .. } => values.count(),
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Vector::Float32(values) => out.extend(values.iter().flat_map(|v| float32_bytes(*v))),
            Vector::Float64(values) => out.extend(values.iter().flat_map(|v| float_bytes(*v))),
            Vector::Int8(values) => out.extend(values.iter().map(|v| v.cast_unsigned())),
            Vector::Binary(values) => out.extend_from_slice(values),
            Vector::Sparse { values, .. } => values.write(out),
        }
    }

    pub(crate) fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = vec![FIRST];
        let (version, flags, dimensions) = match self {
            Vector::Sparse { dimensions, places, values } => {
                if !matches!(**values, Self::Float32(_) | Self::Float64(_) | Self::Int8(_))
                    || values.count() != places.len()
                {
                    let message = "a sparse vector needs a number for each of its places";
                    return Err(Error::Data(message.to_owned()));
                }
                (2, NORM | SPARSE, *dimensions as usize)
            }
            Vector::Binary(_) => (1, NORM, self.count()),
            _ => (0, NORM, self.count()),
        };
        let too_large = |_| Error::Data(format!("a vector can't have {dimensions} dimensions"));
        out.push(version);
        out.extend(flags.to_be_bytes());
        out.push(self.format());
        out.extend(u32::try_from(dimensions).map_err(too_large)?.to_be_bytes());
        out.extend([0; 8]);
        if let Vector::Sparse { places, .. } = self {
            out.extend(u16::try_from(places.len()).map_err(too_large)?.to_be_bytes());
            out.extend(places.iter().flat_map(|place| place.to_be_bytes()));
        }
        self.write(&mut out);
        Ok(out)
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self> {
        // It is here as a whole, so nothing more would arrive.
        let cut = |e| match e {
            Error::Incomplete => Error::Data("a vector that is cut off".to_owned()),
            e => e,
        };
        Self::read(&mut Input::new(bytes.to_vec())).map_err(cut)
    }

    fn read(input: &mut Input) -> Result<Self> {
        let (first, version) = (input.u8()?, input.u8()?);
        if first != FIRST || version > 2 {
            return Err(Error::Data(format!("a vector of version {version}, which isn't known")));
        }
        let flags = input.u16()?;
        let format = input.u8()?;
        let dimensions = input.u32()?;
        if flags & NORM != 0 {
            input.skip(8)?;
        }
        if flags & SPARSE == 0 {
            return Self::values(input, format, dimensions as usize);
        }
        let count = usize::from(input.u16()?);
        let places = input.take(count * 4)?.as_chunks().0;
        let places = places.iter().map(|place| u32::from_be_bytes(*place)).collect();
        let values = Box::new(Self::values(input, format, count)?);
        Ok(Vector::Sparse { dimensions, places, values })
    }

    fn values(input: &mut Input, format: u8, count: usize) -> Result<Self> {
        let size = |each: usize| count.checked_mul(each).ok_or(Error::Incomplete);
        Ok(match format {
            2 => {
                let bytes = input.take(size(4)?)?.as_chunks::<4>().0.iter();
                let values = bytes.map(|b| read_float(b).map(|value| value as f32));
                Vector::Float32(values.collect::<Result<_>>()?)
            }
            3 => {
                let values = input.take(size(8)?)?.as_chunks::<8>().0;
                let values = values.iter().map(|b| read_float(b));
                Vector::Float64(values.collect::<Result<_>>()?)
            }
            4 => Vector::Int8(input.take(count)?.iter().map(|b| b.cast_signed()).collect()),
            5 => Vector::Binary(input.take(count / 8)?.to_vec()),
            other => return Err(Error::Data(format!("a vector of format {other}"))),
        })
    }

    /// Every value, with zeros for those that a sparse one leaves out. `None` for a binary one.
    pub fn to_f64(&self) -> Option<Vec<f64>> {
        Some(match self {
            Vector::Float32(values) => values.iter().map(|v| f64::from(*v)).collect(),
            Vector::Float64(values) => values.clone(),
            Vector::Int8(values) => values.iter().map(|v| f64::from(*v)).collect(),
            Vector::Binary(_) => return None,
            Vector::Sparse { dimensions, places, values } => {
                let mut all = vec![0.0; *dimensions as usize];
                for (place, value) in places.iter().zip(values.to_f64()?) {
                    *all.get_mut(*place as usize)? = value;
                }
                all
            }
        })
    }

    /// The same, unless some would be rounded.
    pub fn to_f32(&self) -> Option<Vec<f32>> {
        if let Vector::Float32(values) = self {
            return Some(values.clone());
        }
        let exact = |v: f64| Some(v as f32).filter(|short| f64::from(*short) == v || v.is_nan());
        self.to_f64()?.into_iter().map(exact).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors() {
        for vector in [
            Vector::Float32(vec![1.5, -0.25, 0.0]),
            Vector::Float64(vec![0.1, f64::MAX]),
            Vector::Int8(vec![-128, 0, 127]),
            Vector::Binary(vec![0b1010_0000, 7]),
            Vector::Sparse {
                dimensions: 10,
                places: vec![1, 9],
                values: Box::new(Vector::Float32(vec![2.5, -3.0])),
            },
        ] {
            let bytes = vector.to_bytes().unwrap();
            assert_eq!(Vector::from_bytes(&bytes).unwrap(), vector);
            for length in 0..bytes.len() {
                assert!(matches!(Vector::from_bytes(&bytes[..length]), Err(Error::Data(_))));
            }
        }
        let sparse =
            |values| Vector::Sparse { dimensions: 3, places: vec![2], values: Box::new(values) };
        assert_eq!(sparse(Vector::Int8(vec![7])).to_f32().unwrap(), [0.0, 0.0, 7.0]);
        assert!(sparse(Vector::Int8(vec![7, 8])).to_bytes().is_err());
        assert!(sparse(Vector::Binary(vec![7])).to_bytes().is_err());
        assert_eq!(Vector::Float64(vec![0.1]).to_f32(), None);
    }
}
