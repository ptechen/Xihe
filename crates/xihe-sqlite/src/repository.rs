//! Define fixed, named operations. Bind counts are checked at the call site.
//! A caller cannot change statements or get at the underlying SQLx executor.
use crate::Store;

pub trait Access {
    fn store(&self) -> &Store;
}

impl Access for Store {
    fn store(&self) -> &Store {
        self
    }
}

macro_rules! operation {
    ($vis:vis fetch $name:ident ($n:literal,$ty:ty) => $sql:expr) => {
        #[doc = concat!("Read one matching `", stringify!($name), "` record.")]
        $vis fn $name(&self, values: [&dyn crate::Bind; $n]) -> crate::Result<$ty> {
            self.store().one($sql, &values, |r| r.get(0))
        }
    };
    ($vis:vis scan $name:ident ($n:literal,$ty:ty) => $sql:expr) => {
        #[doc = concat!("List matching `", stringify!($name), "` records.")]
        $vis fn $name(&self, values: [&dyn crate::Bind; $n]) -> crate::Result<impl Iterator<Item = crate::Result<$ty>>> {
            Ok(self.store().read($sql, &values)?.into_iter().map(|r| r.get(0)))
        }
    };
    ($vis:vis init $name:ident ($module:literal, $options:literal, $schema:expr, $recovery:expr)) => {
        #[doc = concat!("Initialize the ", $module, " schema on its owner connection.")]
        $vis fn $name(&self) -> crate::Result<()> {
            self.store().migrate($module, $options, $schema, $recovery)
        }
    };
    ($vis:vis write $name:ident ($n:literal) => $sql:expr) => {
        #[doc = concat!("Apply `", stringify!($name), "` and return the affected row count.")]
        $vis fn $name(&self, values: [&dyn crate::Bind; $n]) -> crate::Result<usize> {
            self.store().write($sql, &values)
        }
    };
    ($vis:vis script $name:ident (0) => $sql:expr) => {
        #[doc = concat!("Run `", stringify!($name), "`.")]
        $vis fn $name(&self) -> crate::Result<()> { self.store().script($sql) }
    };
    ($vis:vis one $name:ident ($n:literal) => $sql:expr) => {
        #[doc = concat!("Decode one matching `", stringify!($name), "` record.")]
        $vis fn $name<T>(&self, values: [&dyn crate::Bind; $n], decode: impl FnOnce(&crate::Record) -> crate::Result<T>) -> crate::Result<T> {
            self.store().one($sql, &values, decode)
        }
    };
    ($vis:vis list $name:ident ($n:literal) => $sql:expr) => {
        #[doc = concat!("Read `", stringify!($name), "` in storage order.")]
        $vis fn $name<T>(&self, values: [&dyn crate::Bind; $n], mut decode: impl FnMut(&crate::Record) -> crate::Result<T>) -> crate::Result<impl Iterator<Item=crate::Result<T>>> {
            Ok(self.store().read($sql, &values)?.into_iter().map(move |row| decode(&row)))
        }
    };
    ($vis:vis rows $name:ident ($n:literal) => $sql:expr) => {
        #[doc = concat!("Fetch the records for `", stringify!($name), "`.")]
        $vis fn $name(&self, values: [&dyn crate::Bind; $n]) -> crate::Result<Vec<crate::Record>> {
            self.store().read($sql, &values)
        }
    };
    ($vis:vis keys $name:ident (0) => $sql:expr) => {
        #[doc = concat!("List the task IDs for `", stringify!($name), "`.")]
        $vis fn $name(&self) -> crate::Result<Vec<String>> {
            self.store().read($sql, &[])?.iter().map(|row| row.get(0)).collect()
        }
    };
    ($vis:vis exists $name:ident ($n:literal) => $sql:expr) => {
        #[doc = concat!("Check `", stringify!($name), "`.")]
        $vis fn $name(&self, values: [&dyn crate::Bind; $n]) -> crate::Result<bool> {
            Ok(!self.store().read($sql, &values)?.is_empty())
        }
    };
}

macro_rules! repository {
    ($name:ident; $($kind:ident $method:ident $args:tt $(=> $sql:expr)?;)+) => {
        #[doc = concat!("Storage operations for `", stringify!($name), "`.")]
        pub trait $name: crate::repository::Access {
            $(operation!($kind $method $args $(=> $sql)?);)+
        }
        impl $name for crate::Store {}
    }
}

#[cfg(feature = "test-support")]
macro_rules! fixture_methods {
    ($($kind:ident $method:ident $args:tt => $sql:expr;)+) => {
        $(operation!(pub $kind $method $args => $sql);)+
    }
}
