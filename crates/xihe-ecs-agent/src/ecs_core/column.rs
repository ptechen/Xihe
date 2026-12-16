//! 本地值、共享只读值和移交给单个系统的独占值。
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

pub(crate) enum Column<T> {
    Local(T),
    Read(Arc<T>),
    Write(Arc<T>),
}

impl<T> Column<T> {
    pub(crate) fn into_local(self) -> T {
        match self {
            Self::Local(value) => value,
            _ => unreachable!("a borrowed column cannot leave its view"),
        }
    }

    pub(crate) fn writable(&self) -> bool {
        !matches!(self, Self::Read(_))
    }
}

impl<T> Deref for Column<T> {
    type Target = T;
    fn deref(&self) -> &T {
        match self {
            Self::Local(value) => value,
            Self::Read(value) | Self::Write(value) => value,
        }
    }
}

impl<T> DerefMut for Column<T> {
    fn deref_mut(&mut self) -> &mut T {
        match self {
            Self::Local(value) => value,
            Self::Write(value) => Arc::get_mut(value).expect("writer has sole ownership"),
            Self::Read(_) => panic!("write access was not declared for this column"),
        }
    }
}
