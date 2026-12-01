//! Package object references. Every "index into this package's object
//! graph" field (class, outer, super, archetype, ...) uses the same
//! convention across every engine generation: `0` is null, a positive value
//! is a 1-based index into the export table, and a negative value is a
//! 1-based index (negated) into the import table.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectRef {
    Null,
    Export(u32),
    Import(u32),
}

impl ObjectRef {
    pub fn from_raw(value: i32) -> Self {
        use std::cmp::Ordering::*;
        match value.cmp(&0) {
            Equal => ObjectRef::Null,
            Greater => ObjectRef::Export((value - 1) as u32),
            Less => ObjectRef::Import(value.unsigned_abs() - 1),
        }
    }

    pub fn to_raw(self) -> i32 {
        match self {
            ObjectRef::Null => 0,
            ObjectRef::Export(i) => i as i32 + 1,
            ObjectRef::Import(i) => -(i as i32) - 1,
        }
    }

    pub fn is_null(self) -> bool {
        matches!(self, ObjectRef::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_null_export_and_import() {
        for raw in [0, 1, 5, -1, -5] {
            assert_eq!(ObjectRef::from_raw(raw).to_raw(), raw);
        }
    }

    #[test]
    fn classifies_correctly() {
        assert_eq!(ObjectRef::from_raw(0), ObjectRef::Null);
        assert_eq!(ObjectRef::from_raw(1), ObjectRef::Export(0));
        assert_eq!(ObjectRef::from_raw(-1), ObjectRef::Import(0));
    }
}
