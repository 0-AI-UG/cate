use serde::{Deserialize, Serialize};

pub const MAX_FILE_PATH_UNITS: usize = 4096;

/// A path interpreted by the owning runtime, never by the requesting client.
/// Native encodings preserve names that cannot be represented as UTF-8. A
/// runtime rejects encodings it cannot interpret; it never substitutes bytes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(
    tag = "encoding",
    content = "path",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum FilePath {
    Utf8(String),
    UnixBytes(Vec<u8>),
    WindowsUtf16(Vec<u16>),
}
impl FilePath {
    /// Recognize a PDF suffix in the original runtime path encoding.
    pub fn is_pdf(&self) -> bool {
        let suffix = b".pdf";
        let bytes = match self {
            Self::Utf8(path) => path.as_bytes(),
            Self::UnixBytes(path) => path,
            Self::WindowsUtf16(path) => {
                return path
                    .get(path.len().saturating_sub(suffix.len())..)
                    .is_some_and(|tail| {
                        tail.len() == suffix.len()
                            && tail.iter().zip(suffix).all(|(&wide, byte)| {
                                u8::try_from(wide).is_ok_and(|wide| wide.eq_ignore_ascii_case(byte))
                            })
                    });
            }
        };
        bytes
            .get(bytes.len().saturating_sub(suffix.len())..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
    }

    /// Number of units in the original path encoding.
    pub fn units(&self) -> usize {
        match self {
            Self::Utf8(path) => path.len(),
            Self::UnixBytes(path) => path.len(),
            Self::WindowsUtf16(path) => path.len(),
        }
    }
    /// Bare native entry name. Encoding determines separators without consulting
    /// the client's OS; validation never grants filesystem access.
    pub fn is_name(&self) -> bool {
        if !self.within_limit() {
            return false;
        }
        match self {
            Self::Utf8(path) => {
                ![".", ".."].contains(&path.as_str()) && !path.contains(['\0', '/', '\\'])
            }
            Self::UnixBytes(path) => {
                path != b"." && path != b".." && !path.iter().any(|b| [0, b'/'].contains(b))
            }
            Self::WindowsUtf16(path) => {
                path != &[46]
                    && path != &[46, 46]
                    && !path.iter().any(|u| [0, 47, 92, 58].contains(u))
            }
        }
    }
    /// The `number`th name to try for a file of this name: the name itself
    /// for 1, then `shot (2).png` and so on, before its ending.
    pub fn numbered(&self, number: u32) -> Self {
        if number <= 1 {
            return self.clone();
        }
        let suffix = format!(" ({number})");
        let dot = |dot: Option<usize>, length| dot.filter(|dot| *dot > 0).unwrap_or(length);
        match self {
            Self::Utf8(name) => {
                let mut name = name.clone();
                name.insert_str(dot(name.rfind('.'), name.len()), &suffix);
                Self::Utf8(name)
            }
            Self::UnixBytes(name) => {
                let mut name = name.clone();
                let at = dot(name.iter().rposition(|b| *b == b'.'), name.len());
                name.splice(at..at, suffix.bytes());
                Self::UnixBytes(name)
            }
            Self::WindowsUtf16(name) => {
                let mut name = name.clone();
                let at = dot(name.iter().rposition(|u| *u == 46), name.len());
                name.splice(at..at, suffix.encode_utf16());
                Self::WindowsUtf16(name)
            }
        }
    }
    /// Join a discovered name in its runtime encoding, preserving native units.
    /// `.` is the root-listing marker. Incompatible native encodings fail.
    pub fn join_name(&self, name: &Self) -> Option<Self> {
        if !self.within_limit() || !name.is_name() {
            return None;
        }
        let joined = match (self, name) {
            (Self::Utf8(parent), Self::Utf8(name)) => Self::Utf8(if parent == "." {
                name.clone()
            } else {
                format!("{parent}/{name}")
            }),
            (Self::Utf8(parent), Self::UnixBytes(name)) => {
                return Self::UnixBytes(parent.as_bytes().to_vec())
                    .join_name(&Self::UnixBytes(name.clone()));
            }
            (Self::Utf8(parent), Self::WindowsUtf16(name)) => {
                return Self::WindowsUtf16(parent.encode_utf16().collect())
                    .join_name(&Self::WindowsUtf16(name.clone()));
            }
            (Self::UnixBytes(parent), Self::Utf8(name)) => {
                return Self::UnixBytes(parent.clone())
                    .join_name(&Self::UnixBytes(name.as_bytes().to_vec()));
            }
            (Self::WindowsUtf16(parent), Self::Utf8(name)) => {
                return Self::WindowsUtf16(parent.clone())
                    .join_name(&Self::WindowsUtf16(name.encode_utf16().collect()));
            }
            (Self::UnixBytes(parent), Self::UnixBytes(name)) => {
                let mut path = if parent == b"." {
                    vec![]
                } else {
                    let mut path = parent.clone();
                    path.push(b'/');
                    path
                };
                path.extend(name);
                Self::UnixBytes(path)
            }
            (Self::WindowsUtf16(parent), Self::WindowsUtf16(name)) => {
                let mut path = if parent == &[46] {
                    vec![]
                } else {
                    let mut path = parent.clone();
                    path.push(47);
                    path
                };
                path.extend(name);
                Self::WindowsUtf16(path)
            }
            _ => return None,
        };
        joined.within_limit().then_some(joined)
    }
    pub fn within_limit(&self) -> bool {
        let length = self.units();
        length != 0 && length <= MAX_FILE_PATH_UNITS
    }

    /// Lexically normalized relative file path; native access still requires confinement.
    pub fn is_relative_file(&self) -> bool {
        fn valid_units<T: PartialEq + Copy>(path: &[T], separator: T, dot: T, nul: T) -> bool {
            !path.contains(&nul)
                && path
                    .split(|&unit| unit == separator)
                    .all(|part| !part.is_empty() && part != [dot] && part != [dot, dot])
        }
        match self {
            Self::Utf8(path) => valid_units(path.as_bytes(), b'/', b'.', 0),
            Self::UnixBytes(path) => valid_units(path, b'/', b'.', 0),
            Self::WindowsUtf16(path) => {
                !path.iter().any(|unit| *unit == 58 || *unit == 92) && valid_units(path, 47, 46, 0)
            }
        }
    }
}
