//! Records: field 0 (a template, for formatting) and fields 1..n.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::db::Value;

#[derive(Debug, Clone, Default)]
pub struct Record {
    pub fields: Vec<Value>,
    /// Stream fields set from data (MsiRecordSetStream), by field.
    pub data: BTreeMap<usize, Vec<u8>>,
}

impl Record {
    /// A record of `n` fields (and field 0).
    pub fn new(n: usize) -> Record {
        Record { fields: vec![Value::Null; n + 1], data: BTreeMap::new() }
    }
    pub fn count(&self) -> usize {
        self.fields.len().saturating_sub(1)
    }
    pub fn get(&self, i: usize) -> &Value {
        static NULL: Value = Value::Null;
        self.fields.get(i).unwrap_or(&NULL)
    }
    pub fn set(&mut self, i: usize, v: Value) -> bool {
        match self.fields.get_mut(i) {
            Some(f) => {
                *f = v;
                self.data.remove(&i);
                true
            }
            None => false,
        }
    }
}
