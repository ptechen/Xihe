//! Preserve the v1 field names for import/export. Store each top-level entry
//! independently, with a stable key and an explicit order for array fields.
use super::*;
use serde_json::Map;

struct Collection {
    field: &'static str,
    read: &'static str,
    remove: &'static str,
    save: &'static str,
}

macro_rules! collection {
    ($field:literal, $table:literal) => {
        Collection {
            field: $field,
            read: concat!("SELECT key,data FROM ", $table, " ORDER BY position"),
            remove: concat!("DELETE FROM ", $table, " WHERE key=?"),
            save: concat!("INSERT INTO ", $table, " VALUES(?,?,?) ON CONFLICT(key) DO UPDATE SET position=excluded.position,data=excluded.data"),
        }
    };
}

const TABLES: &[Collection] = &[
    collection!("agents", "agents"),
    collection!("models", "models"),
    collection!("desks", "desks"),
    collection!("addons", "addons"),
    collection!("versions", "addon_versions"),
    collection!("learning", "learning_profiles"),
    collection!("extension_grants", "extension_grants"),
    collection!("evolution", "evolution_configs"),
    collection!("entries", "knowledge"),
    collection!("schedules", "schedules"),
];

#[derive(Default, PartialEq)]
pub(super) struct Config {
    settings: Value,
    fields: HashMap<&'static str, Map<String, Value>>,
}

fn desk_key(desk: &Value) -> String {
    json!([desk["agent"], desk["model"]]).to_string()
}

impl Config {
    pub(super) fn split(mut settings: Value) -> Result<Self> {
        let object = settings.as_object_mut().ok_or(Error::Corrupt)?;
        object.remove("rooms");
        let mut fields = HashMap::new();
        let mut entries = Map::new();
        let mut schedules = Map::new();
        for table in TABLES {
            let Some(value) = object.remove(table.field) else {
                continue;
            };
            let mut rows = Map::new();
            match value {
                Value::Array(array) => {
                    let mut order = Vec::new();
                    for mut row in array {
                        let key = if table.field == "desks" {
                            let key = desk_key(&row);
                            let obj = row.as_object_mut().ok_or(Error::Corrupt)?;
                            if let Some(v) = obj.remove("entries") {
                                entries.insert(key.clone(), v);
                            }
                            if let Some(v) = obj.remove("schedules") {
                                schedules.insert(key.clone(), v);
                            }
                            key
                        } else {
                            row["id"].as_str().ok_or(Error::Corrupt)?.to_owned()
                        };
                        order.push(key.clone());
                        if rows.insert(key, row).is_some() {
                            return Err(Error::Conflict);
                        }
                    }
                    object.insert(table.field.into(), json!(order));
                }
                Value::Object(map) => {
                    rows = map;
                    object.insert(table.field.into(), json!({}));
                }
                _ => return Err(Error::Corrupt),
            }
            fields.insert(table.field, rows);
        }
        fields.insert("entries", entries);
        fields.insert("schedules", schedules);
        Ok(Self { settings, fields })
    }

    pub(super) fn join(&self) -> Result<Value> {
        let mut settings = self.settings.clone();
        for table in TABLES {
            let Some(field) = settings.get_mut(table.field) else {
                continue;
            };
            let empty = Map::new();
            let rows = self.fields.get(table.field).unwrap_or(&empty);
            if let Some(order) = field.as_array_mut() {
                if order.len() != rows.len() {
                    return Err(Error::Corrupt);
                }
                for id in order {
                    let key = id.as_str().ok_or(Error::Corrupt)?;
                    let mut row = rows.get(key).ok_or(Error::Corrupt)?.clone();
                    if table.field == "desks" {
                        for name in ["entries", "schedules"] {
                            if let Some(value) = self.fields.get(name).and_then(|map| map.get(key))
                            {
                                row[name] = value.clone();
                            }
                        }
                    }
                    *id = row;
                }
            } else {
                *field = Value::Object(rows.clone());
            }
        }
        Ok(settings)
    }

    pub(super) fn read(db: &Store) -> Result<(i64, Self)> {
        let (revision, settings) =
            db.one("SELECT revision,data FROM settings WHERE id=1", &[], |r| {
                Ok((r.get(0)?, parse(r.get(1)?)?))
            })?;
        let mut fields = HashMap::new();
        for table in TABLES {
            let rows = db
                .read(table.read, &[])?
                .iter()
                .map(|r| Ok((r.get(0)?, parse(r.get(1)?)?)))
                .collect::<Result<_>>()?;
            fields.insert(table.field, rows);
        }
        Ok((revision, Self { settings, fields }))
    }

    pub(super) fn write(&self, db: &Store, previous: &Self, revision: i64) -> Result<()> {
        let changed = if revision == 0 {
            db.write(
                "INSERT INTO settings VALUES(1,1,?)",
                &params![self.settings.to_string()],
            )?
        } else if self.settings == previous.settings {
            db.write(
                "UPDATE settings SET revision=revision+1 WHERE id=1 AND revision=?",
                &params![revision],
            )?
        } else {
            db.write(
                "UPDATE settings SET revision=revision+1, data=? WHERE id=1 AND revision=?",
                &params![self.settings.to_string(), revision],
            )?
        };
        if changed != 1 {
            return Err(Error::Conflict);
        }
        let empty = Map::new();
        for table in TABLES {
            let old = previous.fields.get(table.field).unwrap_or(&empty);
            let new = self.fields.get(table.field).unwrap_or(&empty);
            for key in old.keys().filter(|key| !new.contains_key(*key)) {
                db.write(table.remove, &params![key])?;
            }
            for (position, (key, data)) in new.iter().enumerate() {
                if old.get(key) != Some(data) {
                    db.write(table.save, &params![key, position, data.to_string()])?;
                }
            }
        }
        Ok(())
    }
}
