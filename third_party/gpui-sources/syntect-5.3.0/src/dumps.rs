//! Methods for dumping serializable structs to a compressed format,
//! used to allow fast startup times
//!
//! Currently syntect serializes [`SyntaxSet`] structs with [`dump_to_uncompressed_file`]
//! into `.packdump` files and likewise [`ThemeSet`] structs to `.themedump` files with [`dump_to_file`].
//!
//! You can use these methods to manage your own caching of compiled syntaxes and
//! themes. And even your own `serde::Serialize` structures if you want to
//! be consistent with your format.
//!
//! [`SyntaxSet`]: ../parsing/struct.SyntaxSet.html
//! [`dump_to_uncompressed_file`]: fn.dump_to_uncompressed_file.html
//! [`ThemeSet`]: ../highlighting/struct.ThemeSet.html
//! [`dump_to_file`]: fn.dump_to_file.html
#[cfg(feature = "theme-defaults")]
use crate::highlighting::ThemeSet;
#[cfg(feature = "syntax-defaults")]
use crate::parsing::SyntaxSet;
#[cfg(all(feature = "dump-load-core", not(feature = "json-dumps")))]
use bincode::deserialize_from;
#[cfg(all(feature = "dump-create-core", not(feature = "json-dumps")))]
use bincode::serialize_into;
#[cfg(not(feature = "json-dumps"))]
use bincode::Result;
#[cfg(feature = "json-dumps")]
type Result<T> = std::io::Result<T>;
#[cfg(all(feature = "dump-load-core", not(feature = "json-dumps")))]
use flate2::bufread::ZlibDecoder;
#[cfg(feature = "dump-create-core")]
use flate2::write::ZlibEncoder;
#[cfg(feature = "dump-create-core")]
use flate2::Compression;
#[cfg(feature = "dump-load-core")]
use serde::de::DeserializeOwned;
#[cfg(feature = "dump-create-core")]
use serde::ser::Serialize;
use std::fs::File;
#[cfg(feature = "dump-load-core")]
use std::io::BufRead;
#[cfg(feature = "dump-create-core")]
use std::io::{BufWriter, Write};
use std::path::Path;

/// Dumps an object to the given writer in a compressed binary format
///
/// The writer uses the selected dump codec and is compressed with `flate2`.
#[cfg(feature = "dump-create-core")]
pub fn dump_to_writer<T: Serialize, W: Write>(to_dump: &T, output: W) -> Result<()> {
    serialize_to_writer_impl(to_dump, output, true)
}

/// Dumps an object to a binary array in the same format as [`dump_to_writer`]
///
/// [`dump_to_writer`]: fn.dump_to_writer.html
#[cfg(feature = "dump-create-core")]
pub fn dump_binary<T: Serialize>(o: &T) -> Vec<u8> {
    let mut v = Vec::new();
    dump_to_writer(o, &mut v).unwrap();
    v
}

/// Dumps an encodable object to a file at a given path, in the same format as [`dump_to_writer`]
///
/// If a file already exists at that path it will be overwritten.
///
/// [`dump_to_writer`]: fn.dump_to_writer.html
#[cfg(feature = "dump-create-core")]
pub fn dump_to_file<T: Serialize, P: AsRef<Path>>(o: &T, path: P) -> Result<()> {
    let out = BufWriter::new(File::create(path)?);
    dump_to_writer(o, out)
}

/// A helper function for decoding and decompressing data from a reader
#[cfg(feature = "dump-load-core")]
pub fn from_reader<T: DeserializeOwned, R: BufRead>(input: R) -> Result<T> {
    deserialize_from_reader_impl(input, true)
}

/// Returns a fully loaded object from a binary dump.
///
/// This function panics if the dump is invalid.
#[cfg(feature = "dump-load-core")]
pub fn from_binary<T: DeserializeOwned>(v: &[u8]) -> T {
    from_reader(v).unwrap()
}

/// Returns a fully loaded object from a binary dump file.
#[cfg(feature = "dump-load-core")]
pub fn from_dump_file<T: DeserializeOwned, P: AsRef<Path>>(path: P) -> Result<T> {
    let contents = std::fs::read(path)?;
    from_reader(&contents[..])
}

/// To be used when serializing a [`SyntaxSet`] to a file. A [`SyntaxSet`]
/// itself shall not be compressed, because the data for its lazy-loaded
/// syntaxes are already compressed. Compressing another time just results in
/// bad performance.
#[cfg(feature = "dump-create-core")]
pub fn dump_to_uncompressed_file<T: Serialize, P: AsRef<Path>>(o: &T, path: P) -> Result<()> {
    let out = BufWriter::new(File::create(path)?);
    serialize_to_writer_impl(o, out, false)
}

/// To be used when deserializing a [`SyntaxSet`] that was previously written to
/// file using [dump_to_uncompressed_file].
#[cfg(feature = "dump-load-core")]
pub fn from_uncompressed_dump_file<T: DeserializeOwned, P: AsRef<Path>>(path: P) -> Result<T> {
    let contents = std::fs::read(path)?;
    deserialize_from_reader_impl(&contents[..], false)
}

/// To be used when deserializing a [`SyntaxSet`] from raw data, for example
/// data that has been embedded in your own binary with the [`include_bytes!`]
/// macro.
#[cfg(feature = "dump-load-core")]
pub fn from_uncompressed_data<T: DeserializeOwned>(v: &[u8]) -> Result<T> {
    deserialize_from_reader_impl(v, false)
}

/// Private low level helper function used to implement the public API.
#[cfg(feature = "dump-create-core")]
fn serialize_to_writer_impl<T: Serialize, W: Write>(
    to_dump: &T,
    output: W,
    use_compression: bool,
) -> Result<()> {
    #[cfg(feature = "json-dumps")]
    {
        if use_compression {
            let mut encoder = ZlibEncoder::new(output, Compression::best());
            serde_json::to_writer(&mut encoder, to_dump)?;
            encoder.finish()?.flush()?;
        } else {
            let mut output = output;
            serde_json::to_writer(&mut output, to_dump)?;
            output.flush()?;
        }
        Ok(())
    }
    #[cfg(not(feature = "json-dumps"))]
    {
        if use_compression {
            let mut encoder =
                std::io::BufWriter::new(ZlibEncoder::new(output, Compression::best()));
            serialize_into(&mut encoder, to_dump)
        } else {
            serialize_into(output, to_dump)
        }
    }
}

/// Private low level helper function used to implement the public API.
#[cfg(feature = "dump-load-core")]
fn deserialize_from_reader_impl<T: DeserializeOwned, R: BufRead>(
    input: R,
    use_compression: bool,
) -> Result<T> {
    #[cfg(feature = "json-dumps")]
    {
        if use_compression {
            let json = read_complete_zlib_stream(input)?;
            Ok(serde_json::from_slice(&json)?)
        } else {
            Ok(serde_json::from_reader(input)?)
        }
    }
    #[cfg(not(feature = "json-dumps"))]
    {
        if use_compression {
            let mut decoder = ZlibDecoder::new(input);
            deserialize_from(&mut decoder)
        } else {
            deserialize_from(input)
        }
    }
}

#[cfg(feature = "json-dumps")]
fn read_complete_zlib_stream(mut input: impl BufRead) -> Result<Vec<u8>> {
    use flate2::{Decompress, FlushDecompress, Status};
    use std::io::{Error, ErrorKind};

    let mut decoder = Decompress::new(true);
    let mut json = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let consumed_before = decoder.total_in();
        let written_before = decoder.total_out();
        let status = decoder
            .decompress(input.fill_buf()?, &mut buffer, FlushDecompress::None)
            .map_err(|error| Error::new(ErrorKind::InvalidData, error))?;
        let consumed = (decoder.total_in() - consumed_before) as usize;
        let written = (decoder.total_out() - written_before) as usize;
        input.consume(consumed);
        json.extend_from_slice(&buffer[..written]);
        if status == Status::StreamEnd {
            if input.fill_buf()?.is_empty() {
                return Ok(json);
            }
            return Err(Error::new(
                ErrorKind::InvalidData,
                "trailing compressed data",
            ));
        }
        if consumed == 0 && written == 0 {
            return Err(Error::new(
                ErrorKind::UnexpectedEof,
                "incomplete zlib stream",
            ));
        }
    }
}

#[cfg(all(feature = "syntax-defaults", feature = "json-dumps"))]
const DEFAULT_NONEWLINES_PACKDUMP: &[u8] =
    include_bytes!("../assets/default_nonewlines.packdump.json");
#[cfg(all(feature = "syntax-defaults", not(feature = "json-dumps")))]
const DEFAULT_NONEWLINES_PACKDUMP: &[u8] = include_bytes!("../assets/default_nonewlines.packdump");

#[cfg(all(feature = "syntax-defaults", feature = "json-dumps"))]
const DEFAULT_NEWLINES_PACKDUMP: &[u8] = include_bytes!("../assets/default_newlines.packdump.json");
#[cfg(all(feature = "syntax-defaults", not(feature = "json-dumps")))]
const DEFAULT_NEWLINES_PACKDUMP: &[u8] = include_bytes!("../assets/default_newlines.packdump");

#[cfg(all(feature = "theme-defaults", feature = "json-dumps"))]
const DEFAULT_THEMEDUMP: &[u8] = include_bytes!("../assets/default.themedump.json");
#[cfg(all(feature = "theme-defaults", not(feature = "json-dumps")))]
const DEFAULT_THEMEDUMP: &[u8] = include_bytes!("../assets/default.themedump");

#[cfg(feature = "syntax-defaults")]
impl SyntaxSet {
    /// Instantiates a new syntax set from a binary dump of Sublime Text's default open source
    /// syntax definitions.
    ///
    /// These dumps are included in this library's binary for convenience.
    ///
    /// This method loads the version for parsing line strings with no `\n` characters at the end.
    /// If you're able to efficiently include newlines at the end of strings, use
    /// [`load_defaults_newlines`] since it works better. See [`SyntaxSetBuilder::add_from_folder`]
    /// for more info on this issue.
    ///
    /// This is the recommended way of creating a syntax set for non-advanced use cases. It is also
    /// significantly faster than loading the YAML files.
    ///
    /// Note that you can load additional syntaxes after doing this. If you want you can even use
    /// the fact that SyntaxDefinitions are serializable to cache dumps of
    /// additional syntaxes yourself.
    ///
    /// [`load_defaults_newlines`]: #method.load_defaults_nonewlines
    /// [`SyntaxSetBuilder::add_from_folder`]: struct.SyntaxSetBuilder.html#method.add_from_folder
    pub fn load_defaults_nonewlines() -> SyntaxSet {
        #[cfg(feature = "metadata")]
        {
            let mut ps: SyntaxSet = from_uncompressed_data(DEFAULT_NONEWLINES_PACKDUMP).unwrap();
            let metadata = from_binary(include_bytes!("../assets/default_metadata.packdump"));
            ps.metadata = metadata;
            ps
        }
        #[cfg(not(feature = "metadata"))]
        {
            from_uncompressed_data(DEFAULT_NONEWLINES_PACKDUMP).unwrap()
        }
    }

    /// Same as [`load_defaults_nonewlines`] but for parsing line strings with newlines at the end.
    ///
    /// These are separate methods because thanks to linker garbage collection, only the serialized
    /// dumps for the method(s) you call will be included in the binary (each is ~200kb for now).
    ///
    /// [`load_defaults_nonewlines`]: #method.load_defaults_nonewlines
    pub fn load_defaults_newlines() -> SyntaxSet {
        #[cfg(feature = "metadata")]
        {
            let mut ps: SyntaxSet = from_uncompressed_data(DEFAULT_NEWLINES_PACKDUMP).unwrap();
            let metadata = from_binary(include_bytes!("../assets/default_metadata.packdump"));
            ps.metadata = metadata;
            ps
        }
        #[cfg(not(feature = "metadata"))]
        {
            from_uncompressed_data(DEFAULT_NEWLINES_PACKDUMP).unwrap()
        }
    }
}

#[cfg(feature = "theme-defaults")]
impl ThemeSet {
    /// Loads the set of default themes
    /// Currently includes (these are the keys for the map):
    ///
    /// - `base16-ocean.dark`,`base16-eighties.dark`,`base16-mocha.dark`,`base16-ocean.light`
    /// - `InspiredGitHub` from [here](https://github.com/sethlopezme/InspiredGitHub.tmtheme)
    /// - `Solarized (dark)` and `Solarized (light)`
    pub fn load_defaults() -> ThemeSet {
        from_binary(DEFAULT_THEMEDUMP)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(all(
        feature = "yaml-load",
        feature = "dump-create-core",
        feature = "dump-load-core",
        feature = "parsing-core"
    ))]
    #[test]
    fn can_dump_and_load() {
        use super::*;
        use crate::utils::testdata;

        let ss = &*testdata::PACKAGES_SYN_SET;

        let bin = dump_binary(&ss);
        println!("{:?}", bin.len());
        let ss2: SyntaxSet = from_binary(&bin[..]);
        assert_eq!(ss.syntaxes().len(), ss2.syntaxes().len());
    }

    #[cfg(all(
        feature = "yaml-load",
        feature = "dump-create-core",
        feature = "dump-load-core"
    ))]
    #[test]
    fn dump_is_deterministic() {
        use super::*;
        use crate::parsing::SyntaxSetBuilder;
        use crate::utils::testdata;

        let ss1 = &*testdata::PACKAGES_SYN_SET;
        let bin1 = dump_binary(&ss1);

        let mut builder2 = SyntaxSetBuilder::new();
        builder2
            .add_from_folder("testdata/Packages", false)
            .unwrap();
        let ss2 = builder2.build();
        let bin2 = dump_binary(&ss2);
        // This is redundant, but assert_eq! can be really slow on a large
        // vector, so check the length first to fail faster.
        assert_eq!(bin1.len(), bin2.len());
        assert_eq!(bin1, bin2);
    }

    #[cfg(feature = "theme-defaults")]
    #[test]
    fn has_default_themes() {
        use crate::highlighting::ThemeSet;
        let themes = ThemeSet::load_defaults();
        assert!(themes.themes.len() > 4);
    }
}
