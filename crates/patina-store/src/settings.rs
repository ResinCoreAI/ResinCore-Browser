//! Table `settings` (design §10): small named values, read before the first frame.

use std::path::Path;

use crate::StoreError;
use crate::codec::{Reader, Writer};
use crate::log::{FRAME_OVERHEAD, LogOptions, MAX_PAYLOAD};
use crate::table::{Schema, Table, TableReport, TableStats};

/// Longest setting name.
pub const MAX_KEY_BYTES: usize = 256;
/// Largest string or byte value.
pub const MAX_VALUE_BYTES: usize = 64 * 1024;
/// Most settings.
pub const MAX_ENTRIES: usize = 4096;

/// A setting value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingValue {
    /// A flag.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// Text.
    Str(String),
    /// Opaque bytes.
    Bytes(Vec<u8>),
}

/// Schema of the `settings` table.
#[derive(Debug)]
pub struct SettingsSchema;

const _: () = assert!(FRAME_OVERHEAD + 4 + MAX_KEY_BYTES + 5 + MAX_VALUE_BYTES <= MAX_PAYLOAD);

impl Schema for SettingsSchema {
    const TAG: [u8; 4] = *b"sets";
    const MAX_ENTRIES: usize = MAX_ENTRIES;
    type Key = String;
    type Value = SettingValue;

    fn encode_key(k: &String, w: &mut Writer) -> Result<(), StoreError> {
        w.str(k, MAX_KEY_BYTES, "setting name")
    }
    fn decode_key(r: &mut Reader<'_>) -> Result<String, StoreError> {
        r.str(MAX_KEY_BYTES)
    }
    fn encode_value(v: &SettingValue, w: &mut Writer) -> Result<(), StoreError> {
        match v {
            SettingValue::Bool(b) => {
                w.u8(0);
                w.bool(*b);
            }
            SettingValue::Int(i) => {
                w.u8(1);
                w.i64(*i);
            }
            SettingValue::Str(s) => {
                w.u8(2);
                w.str(s, MAX_VALUE_BYTES, "setting value")?;
            }
            SettingValue::Bytes(b) => {
                w.u8(3);
                w.bytes(b, MAX_VALUE_BYTES, "setting value")?;
            }
        }
        Ok(())
    }
    fn decode_value(r: &mut Reader<'_>) -> Result<SettingValue, StoreError> {
        match r.u8()? {
            0 => Ok(SettingValue::Bool(r.bool()?)),
            1 => Ok(SettingValue::Int(r.i64()?)),
            2 => Ok(SettingValue::Str(r.str(MAX_VALUE_BYTES)?)),
            3 => Ok(SettingValue::Bytes(r.bytes(MAX_VALUE_BYTES)?)),
            _ => Err(StoreError::Malformed("setting type")),
        }
    }
}

/// The settings table.
#[derive(Debug)]
pub struct SettingsStore {
    table: Table<SettingsSchema>,
}

impl SettingsStore {
    /// Opens the table file at `path`.
    pub fn open(path: &Path, opts: LogOptions) -> Result<(SettingsStore, TableReport), StoreError> {
        let (table, report) = Table::open(path, opts)?;
        Ok((SettingsStore { table }, report))
    }

    /// The value of `name`.
    pub fn get(&self, name: &str) -> Option<&SettingValue> {
        self.table.get(&name.to_owned())
    }

    /// A boolean setting, or `default` if unset or of another type.
    pub fn get_bool(&self, name: &str, default: bool) -> bool {
        match self.get(name) {
            Some(SettingValue::Bool(b)) => *b,
            _ => default,
        }
    }

    /// An integer setting, or `default` if unset or of another type.
    pub fn get_int(&self, name: &str, default: i64) -> i64 {
        match self.get(name) {
            Some(SettingValue::Int(i)) => *i,
            _ => default,
        }
    }

    /// A string setting, if set and a string.
    pub fn get_str(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Some(SettingValue::Str(s)) => Some(s),
            _ => None,
        }
    }

    /// Sets `name` (no write if the value is unchanged).
    pub fn set(&mut self, name: &str, value: SettingValue) -> Result<(), StoreError> {
        if self.get(name) == Some(&value) {
            return Ok(());
        }
        self.table.put(name.to_owned(), value)
    }

    /// Removes `name`.
    pub fn remove(&mut self, name: &str) -> Result<bool, StoreError> {
        self.table.delete(&name.to_owned())
    }

    /// Every setting, sorted by name.
    pub fn entries(&self) -> Vec<(String, SettingValue)> {
        let mut v: Vec<_> = self
            .table
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    /// Size counters.
    pub fn stats(&self) -> TableStats {
        self.table.stats()
    }

    /// Forces unsynced data to disk.
    pub fn sync(&mut self) -> Result<(), StoreError> {
        self.table.sync()
    }
}
