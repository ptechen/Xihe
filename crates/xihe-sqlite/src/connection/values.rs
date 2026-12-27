use crate::{Error, Result};
use sqlx::{
    Arguments, Row, ValueRef,
    sqlite::{SqliteArguments, SqliteRow},
};

/// Bound arguments for a storage operation.
#[derive(Default)]
pub struct Values(pub(super) SqliteArguments<'static>);

/// A value that can be stored in a SQLite column.
pub trait Bind {
    /// Append a copy to the owned request.
    fn bind(&self, args: &mut Values) -> Result<()>;
}

impl<T: Bind + ?Sized> Bind for &T {
    fn bind(&self, args: &mut Values) -> Result<()> {
        (*self).bind(args)
    }
}

impl<T: Bind> Bind for Option<T> {
    fn bind(&self, args: &mut Values) -> Result<()> {
        match self {
            Some(v) => v.bind(args),
            None => args
                .0
                .add(None::<i64>)
                .map_err(|e| Error::Decode(e.to_string())),
        }
    }
}

impl<const N: usize> Bind for [u8; N] {
    fn bind(&self, args: &mut Values) -> Result<()> {
        self.as_slice().bind(args)
    }
}

/// A database-independent record for converting storage values to domain types.
pub struct Record(pub(super) SqliteRow);

impl Record {
    /// Read a non-null column or use `Option<T>` for a nullable column.
    pub fn get<T: Column>(&self, index: usize) -> Result<T> {
        T::read(self, index)
    }
    fn null(&self, index: usize) -> Result<bool> {
        Ok(self.0.try_get_raw(index)?.is_null())
    }
}

/// Supported output value of a storage operation.
pub trait Column: Sized {
    /// Decode one column with null and range checks.
    fn read(row: &Record, index: usize) -> Result<Self>;
}

impl<T: Column> Column for Option<T> {
    fn read(row: &Record, index: usize) -> Result<Self> {
        if row.null(index)? {
            Ok(None)
        } else {
            T::read(row, index).map(Some)
        }
    }
}

macro_rules! native {
    ($($ty:ty),+) => {$(
        impl Bind for $ty {
            fn bind(&self, args: &mut Values) -> Result<()> {
                args.0.add(self.to_owned()).map_err(|e| Error::Decode(e.to_string()))
            }
        }
    )+};
}
native!(str, [u8], String, Vec<u8>, i64, i32, f64, f32, bool);

macro_rules! output {
    ($($ty:ty),+) => {$(
        impl Column for $ty {
            fn read(row: &Record, index: usize) -> Result<Self> {
                if row.null(index)? {
                    return Err(Error::Decode(format!("unexpected NULL at column {index}")));
                }
                Ok(row.0.try_get(index)?)
            }
        }
    )+};
}
output!(String, Vec<u8>, i64, i32, f64, f32, bool);

macro_rules! integer {
    ($($ty:ty),+) => {$(
        impl Bind for $ty {
            fn bind(&self, args: &mut Values) -> Result<()> {
                i64::try_from(*self).map_err(|_| Error::InvalidQuery)?.bind(args)
            }
        }
        impl Column for $ty {
            fn read(row: &Record, index: usize) -> Result<Self> {
                Self::try_from(row.get::<i64>(index)?).map_err(|_| Error::Decode(format!("integer overflow at column {index}")))
            }
        }
    )+};
}
integer!(u8, u16, u32, u64, usize, i8, i16, isize);

/// Borrow heterogeneous inputs for a named operation without moving them.
#[macro_export]
macro_rules! params {
    ($($value:expr),* $(,)?) => { [$(&$value as &dyn $crate::Bind),*] };
}

// Decode fixed projections inside the repository. More complex domain objects
// can still validate and assemble their fields from a Record.
macro_rules! tuple {
    ($($index:literal:$t:ident),+) => {
        impl<$($t:Column),+> Column for ($($t,)+) {
            fn read(row:&Record,start:usize)->Result<Self> {
                Ok(($(row.get::<$t>(start+$index)?,)+))
            }
        }
    };
}
tuple!(0:A,1:B);
tuple!(0:A,1:B,2:C);
tuple!(0:A,1:B,2:C,3:D);
