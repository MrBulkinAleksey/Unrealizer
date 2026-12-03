//! Engine release (`4.18`, `5.1`, ...) for cooked UE4/UE5 content.
//!
//! Cooked games are usually saved *unversioned*: the package says nothing
//! about which engine wrote it, so the reader must be told (FModel and
//! UEViewer ask the same question). `--ue 4.18` on the command line, or
//! `UNREALIZER_UE_VERSION=4.18`, sets the default used for such packages.
//! Version-dependent layouts in the asset readers compare against this the
//! way CUE4Parse compares `Ar.Game >= GAME_UE4_xx`.

use std::sync::RwLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UeVersion {
    pub major: u8,
    pub minor: u8,
    pub ut4: bool,
}

pub const fn ue(major: u8, minor: u8) -> UeVersion {
    UeVersion {
        major,
        minor,
        ut4: false,
    }
}

/// Unreal Tournament 4 (`++UT+Release-Next`, CL 3525360): hybrid UE4.16
/// export table (`file_version_ue4 = 513`) with pre-split skeletal mesh v5.
pub const UT4: UeVersion = UeVersion {
    major: 4,
    minor: 16,
    ut4: true,
};

impl UeVersion {
    pub const fn is_ut4(self) -> bool {
        self.ut4
    }
}

impl std::fmt::Display for UeVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.ut4 {
            write!(f, "ut4")
        } else {
            write!(f, "{}.{}", self.major, self.minor)
        }
    }
}

impl std::str::FromStr for UeVersion {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let t = s.trim().to_ascii_lowercase();
        if matches!(t.as_str(), "ut4" | "ue4_ut4") {
            return Ok(UT4);
        }
        let t = t.trim_start_matches("ue").trim_start_matches('_');
        let mut it = t.split(['.', '_']);
        let major: u8 = it
            .next()
            .and_then(|x| x.parse().ok())
            .ok_or_else(|| bad(s))?;
        let minor: u8 = it.next().unwrap_or("0").parse().map_err(|_| bad(s))?;
        let v = ue(major, minor);
        if !(ue(4, 0)..=ue(5, 9)).contains(&v) {
            return Err(bad(s));
        }
        Ok(v)
    }
}

fn bad(s: &str) -> String {
    format!("`{s}` is not an engine version; use e.g. 4.15, 4.27, 5.1, 5.4 or ut4")
}

impl UeVersion {
    /// `FileVersionUE4` this release writes (CUE4Parse `EGame.cs`).
    pub fn file_version_ue4(self) -> i32 {
        if self.major >= 5 {
            return 522;
        }
        const TABLE: [i32; 28] = [
            342, 352, 363, 382, 385, 401, 413, 434, 451, 482, 482, 498, 504, 505, 508, 510, 513,
            513, 514, 516, 516, 517, 517, 517, 518, 518, 519, 522,
        ];
        TABLE[(self.minor as usize).min(TABLE.len() - 1)]
    }

    /// `FileVersionUE5` this release writes (0 for UE4).
    pub fn file_version_ue5(self) -> i32 {
        match (self.major, self.minor) {
            (4, _) => 0,
            (5, 0) => 1004,
            (5, 1) => 1008,
            (5, 2) | (5, 3) => 1009,
            (5, 4) => 1012,
            (5, 5) => 1013,
            (5, 6) => 1017,
            _ => 1018,
        }
    }

    /// Best guess of the release from a versioned package's file versions.
    pub fn from_file_versions(ue4: i32, ue5: i32) -> Self {
        if ue5 >= 1000 {
            return match ue5 {
                ..=1004 => ue(5, 0),
                ..=1008 => ue(5, 1),
                ..=1010 => ue(5, 3),
                ..=1012 => ue(5, 4),
                ..=1015 => ue(5, 5),
                ..=1017 => ue(5, 6),
                _ => ue(5, 7),
            };
        }
        let mut best = ue(4, 0);
        for minor in 0..=27 {
            if ue(4, minor).file_version_ue4() <= ue4 {
                best = ue(4, minor);
            }
        }
        // Several releases share a file version; the asset layouts that
        // differ between them are keyed on custom versions we don't track,
        // so prefer the newest release with that number.
        best
    }
}

static DEFAULT: RwLock<Option<UeVersion>> = RwLock::new(None);

/// Sets the engine version assumed for unversioned packages.
pub fn set_default(v: Option<UeVersion>) {
    *DEFAULT.write().unwrap_or_else(|e| e.into_inner()) = v;
}

/// The engine version assumed for unversioned packages: `set_default`,
/// else `UNREALIZER_UE_VERSION`.
pub fn default_version() -> Option<UeVersion> {
    if let Some(v) = *DEFAULT.read().unwrap_or_else(|e| e.into_inner()) {
        return Some(v);
    }
    std::env::var("UNREALIZER_UE_VERSION")
        .ok()
        .and_then(|s| s.parse().ok())
}

#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_maps_versions() {
        let v: UeVersion = "4.18".parse().unwrap();
        assert_eq!(v.file_version_ue4(), 514);
        assert_eq!(
            "UE5.1".parse::<UeVersion>().unwrap().file_version_ue5(),
            1008
        );
        assert_eq!(UeVersion::from_file_versions(522, 1008), ue(5, 1));
        assert_eq!(UeVersion::from_file_versions(510, 0), ue(4, 15));
        assert!("3.0".parse::<UeVersion>().is_err());
    }
}
