use std::collections::HashMap;

use super::{export_bytes, parameter_name, property, tagged_len, Tagged};
use crate::assets::common::{format_name, PkgReader};
use crate::package::Package;

type Guid = [u8; 16];
type Key = (Guid, String);

#[derive(Default)]
pub(crate) struct StaticParameters {
    switches: HashMap<Key, bool>,
    masks: HashMap<Key, [bool; 4]>,
}

impl StaticParameters {
    /// Parents fill in values that the nearer instances do not override.
    pub(crate) fn inherit(&mut self, parent: Self) {
        for (key, value) in parent.switches {
            self.switches.entry(key).or_insert(value);
        }
        for (key, value) in parent.masks {
            self.masks.entry(key).or_insert(value);
        }
    }

    pub(super) fn switch(&self, pkg: &Package, fields: &Tagged<'_>) -> Option<bool> {
        self.switches.get(&expression_key(pkg, fields)?).copied()
    }

    pub(super) fn mask(&self, pkg: &Package, fields: &Tagged<'_>) -> Option<[bool; 4]> {
        self.masks.get(&expression_key(pkg, fields)?).copied()
    }
}

fn expression_key(pkg: &Package, fields: &Tagged<'_>) -> Option<Key> {
    let guid = property(fields, "ExpressionGUID")?.try_into().ok()?;
    let name = parameter_name(pkg, fields)?.to_ascii_lowercase();
    Some((guid, name))
}

pub(crate) fn read_instance(
    pkg: &Package,
    data: &[u8],
    reference: i32,
) -> Option<StaticParameters> {
    let body = export_bytes(pkg, data, reference)?.get(4..)?;
    let (fields, length) = tagged_len(pkg, body)?;
    if !fields
        .iter()
        .any(|(tag, _)| tag.name == "bHasStaticPermutationResource" && tag.bool_value)
    {
        return Some(StaticParameters::default());
    }
    // UT3's FStaticParameterSet is at the end of the export, after the
    // platform-specific material resources. Other UE3 versions add fields.
    if pkg.header.version != 512 || pkg.header.licensee_version != 0 {
        return None;
    }
    read_ut3_suffix(pkg, body.get(length..)?)
}

fn read_ut3_suffix(pkg: &Package, tail: &[u8]) -> Option<StaticParameters> {
    const SWITCH_BYTES: usize = 32; // FName, Value, bOverride, ExpressionGUID
    const MASK_BYTES: usize = 44; // FName, R/G/B/A, bOverride, ExpressionGUID
    const GUID_BYTES: usize = 16;
    const COUNT_BYTES: usize = 4;
    const MAX_PARAMETERS: usize = 128;
    let mut found = None;
    // Work back from the end through the two arrays and accept only a
    // complete, unambiguous layout. The selected node also matches the GUID.
    for mask_count in 0..=MAX_PARAMETERS {
        let Some(mask_start) = tail
            .len()
            .checked_sub(COUNT_BYTES + mask_count * MASK_BYTES)
        else {
            break;
        };
        let mut reader = PkgReader::new(&tail[mask_start..], pkg);
        if reader.read_i32().ok()? != mask_count as i32 {
            continue;
        }
        let Some(masks) = read_entries::<4>(&mut reader, pkg, mask_count) else {
            continue;
        };
        for switch_count in 0..=MAX_PARAMETERS {
            let Some(switch_start) =
                mask_start.checked_sub(COUNT_BYTES + switch_count * SWITCH_BYTES)
            else {
                break;
            };
            if switch_start < GUID_BYTES {
                break;
            }
            if tail[switch_start - GUID_BYTES..switch_start] == [0; GUID_BYTES] {
                continue;
            }
            let mut reader = PkgReader::new(&tail[switch_start..mask_start], pkg);
            if reader.read_i32().ok()? != switch_count as i32 {
                continue;
            }
            let Some(switches) = read_entries::<1>(&mut reader, pkg, switch_count) else {
                continue;
            };
            if found.is_some() {
                return None;
            }
            found = Some(StaticParameters {
                switches: switches
                    .into_iter()
                    .map(|(key, [value])| (key, value))
                    .collect(),
                masks: masks.clone(),
            });
        }
    }
    found
}

fn read_entries<const N: usize>(
    reader: &mut PkgReader<'_>,
    pkg: &Package,
    count: usize,
) -> Option<HashMap<Key, [bool; N]>> {
    let mut entries = HashMap::new();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..count {
        let name = reader.read_fname_index().ok()?;
        let base = pkg.names.get(usize::try_from(name[0]).ok()?)?;
        if base.name.is_empty() || base.name.eq_ignore_ascii_case("None") || name[1] < 0 {
            return None;
        }
        let mut values = [false; N];
        for value in &mut values {
            *value = read_bool(reader)?;
        }
        let overridden = read_bool(reader)?;
        let guid: Guid = reader.reader_mut().read_bytes(16).ok()?.try_into().ok()?;
        let key = (guid, format_name(pkg, name).to_ascii_lowercase());
        if guid == [0; 16] || !seen.insert(key.clone()) {
            return None;
        }
        if overridden {
            entries.insert(key, values);
        }
    }
    Some(entries)
}

fn read_bool(reader: &mut PkgReader<'_>) -> Option<bool> {
    match reader.read_i32().ok()? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}
