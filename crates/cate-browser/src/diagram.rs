use cate_foundation::{ConfinedDirectory, fill_random, sha256_hex};
use cate_protocol::browser_host::{
    CLOSE_DIAGRAM, DIAGRAM_ORIGIN_BYTES, DiagramKind, DiagramMime, DiagramStatus,
    MAX_DIAGRAM_CHUNK_BYTES, MAX_DIAGRAM_SOURCE_BYTES, MAX_DIAGRAM_URL_BYTES, OPEN_DIAGRAM,
    READ_DIAGRAM_RESOURCE,
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    path::Path,
};

const MERMAID: &str = include_str!("../../../assets/browser/diagrams/mermaid.json");
const MATHJAX: &str = include_str!("../../../assets/browser/diagrams/mathjax.json");
const MAX_ASSET: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct MermaidPin {
    members: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct MathJaxPin {
    inputs: MathJaxInputs,
    stix_notice: Notice,
}

#[derive(Deserialize)]
struct MathJaxInputs {
    mathjax: Component,
    font: Component,
}

#[derive(Deserialize)]
struct Component {
    members: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Notice {
    file: String,
    sha256: String,
}

pub(super) struct DiagramResources {
    root: ConfinedDirectory,
    scripts: BTreeMap<String, (DiagramKind, String)>,
    open: Option<Diagram>,
}

struct Diagram {
    kind: DiagramKind,
    origin: String,
    source: Vec<u8>,
}

struct Request {
    initiator: [u8; DIAGRAM_ORIGIN_BYTES],
    url: String,
    offset: u64,
    limit: u32,
}

impl DiagramResources {
    pub(super) fn open(stage: &Path) -> io::Result<Self> {
        let root = ConfinedDirectory::open(stage)?;
        let mermaid: MermaidPin = serde_json::from_str(MERMAID).map_err(io::Error::other)?;
        let mathjax: MathJaxPin = serde_json::from_str(MATHJAX).map_err(io::Error::other)?;
        let script = "mermaid/mermaid.min.js".to_owned();
        let digest = mermaid
            .members
            .get("dist/mermaid.min.js")
            .ok_or_else(|| invalid("missing Mermaid script pin"))?;
        read_asset(&root, &script, digest)?;
        let license = mermaid
            .members
            .get("LICENSE")
            .ok_or_else(|| invalid("missing Mermaid notice pin"))?;
        read_asset(&root, "mermaid/LICENSE", license)?;
        let mut scripts = BTreeMap::from([(script, (DiagramKind::Mermaid, digest.to_owned()))]);
        for (directory, component) in [
            ("mathjax", mathjax.inputs.mathjax),
            ("font", mathjax.inputs.font),
        ] {
            for (member, digest) in component.members {
                let path = format!("{directory}/{member}");
                read_asset(&root, &path, &digest)?;
                if member.ends_with(".js") {
                    scripts.insert(path, (DiagramKind::MathJax, digest));
                }
            }
        }
        read_asset(
            &root,
            &format!("font/{}", mathjax.stix_notice.file),
            &mathjax.stix_notice.sha256,
        )?;
        Ok(Self {
            root,
            scripts,
            open: None,
        })
    }

    pub(super) fn control(
        &mut self,
        opcode: u8,
        mut input: impl Read,
        mut output: impl Write,
    ) -> io::Result<()> {
        match opcode {
            OPEN_DIAGRAM => {
                if self.open.is_some() {
                    return Err(invalid(
                        "close the current diagram before attaching another",
                    ));
                }
                let diagram = Diagram::receive(&mut input)?;
                output.write_all(&[DiagramStatus::Ok as u8])?;
                output.write_all(diagram.origin.as_bytes())?;
                self.open = Some(diagram);
                Ok(())
            }
            READ_DIAGRAM_RESOURCE => self.respond(Request::read(input)?, output),
            CLOSE_DIAGRAM => {
                let origin = read::<DIAGRAM_ORIGIN_BYTES>(input)?;
                let Some(diagram) = &self.open else {
                    return status(output, DiagramStatus::Unavailable);
                };
                if origin != diagram.origin.as_bytes() {
                    return status(output, DiagramStatus::Denied);
                }
                self.open = None;
                status(output, DiagramStatus::Ok)
            }
            _ => Err(io::ErrorKind::Unsupported.into()),
        }
    }

    fn respond(&self, request: Request, output: impl Write) -> io::Result<()> {
        let Some(diagram) = &self.open else {
            return status(output, DiagramStatus::Unavailable);
        };
        let Some(path) = request.path(&diagram.origin) else {
            return status(output, DiagramStatus::Denied);
        };
        if request.limit > MAX_DIAGRAM_CHUNK_BYTES {
            return status(output, DiagramStatus::InvalidRange);
        }
        if path == "diagram.txt" {
            return reply(
                output,
                request.offset,
                request.limit,
                DiagramMime::PlainText,
                &diagram.source,
            );
        }
        let Some((kind, digest)) = self.scripts.get(path) else {
            return status(output, DiagramStatus::Denied);
        };
        if *kind != diagram.kind {
            return status(output, DiagramStatus::Denied);
        }
        let Ok(bytes) = read_asset(&self.root, path, digest) else {
            return status(output, DiagramStatus::Unavailable);
        };
        reply(
            output,
            request.offset,
            request.limit,
            DiagramMime::JavaScript,
            &bytes,
        )
    }
}

impl Diagram {
    fn receive(mut input: impl Read) -> io::Result<Self> {
        let kind = match read::<1>(&mut input)?[0] {
            kind if kind == DiagramKind::Mermaid as u8 => DiagramKind::Mermaid,
            kind if kind == DiagramKind::MathJax as u8 => DiagramKind::MathJax,
            _ => return Err(invalid("invalid diagram kind")),
        };
        let length = u32::from_be_bytes(read(&mut input)?);
        if length > MAX_DIAGRAM_SOURCE_BYTES {
            return Err(invalid("diagram source exceeds its limit"));
        }
        let mut source = vec![0; length as usize];
        input.read_exact(&mut source)?;
        if std::str::from_utf8(&source).is_err() {
            return Err(invalid("diagram source must be UTF-8"));
        }
        let mut nonce = [0; 16];
        fill_random(&mut nonce)?;
        Ok(Self {
            kind,
            origin: format!("cate-diagram://{:032x}", u128::from_be_bytes(nonce)),
            source,
        })
    }
}

impl Request {
    fn read(mut input: impl Read) -> io::Result<Self> {
        let initiator = read(&mut input)?;
        let length = usize::from(u16::from_be_bytes(read(&mut input)?));
        if !(1..=MAX_DIAGRAM_URL_BYTES).contains(&length) {
            return Err(invalid("invalid diagram URL length"));
        }
        let mut url = vec![0; length];
        input.read_exact(&mut url)?;
        Ok(Self {
            initiator,
            url: String::from_utf8(url).map_err(io::Error::other)?,
            offset: u64::from_be_bytes(read(&mut input)?),
            limit: u32::from_be_bytes(read(&mut input)?),
        })
    }

    fn path(&self, origin: &str) -> Option<&str> {
        if self.initiator != origin.as_bytes() {
            return None;
        }
        self.url.strip_prefix(origin)?.strip_prefix('/')
    }
}

fn read_asset(root: &ConfinedDirectory, path: &str, digest: &str) -> io::Result<Vec<u8>> {
    let path = Path::new("resources").join(path);
    let capture = root.read_canonical(&path, MAX_ASSET)?;
    if capture.path != path || sha256_hex(&capture.bytes) != digest {
        return Err(invalid("diagram stage asset differs from its pin"));
    }
    Ok(capture.bytes)
}

fn reply(
    mut output: impl Write,
    offset: u64,
    limit: u32,
    mime: DiagramMime,
    bytes: &[u8],
) -> io::Result<()> {
    let total = bytes.len() as u64;
    if offset > total || (offset == total && limit != 0) {
        return status(output, DiagramStatus::InvalidRange);
    }
    let end = (offset + u64::from(limit)).min(total) as usize;
    let chunk = &bytes[offset as usize..end];
    output.write_all(&[DiagramStatus::Ok as u8, mime as u8])?;
    output.write_all(&total.to_be_bytes())?;
    output.write_all(&(chunk.len() as u32).to_be_bytes())?;
    output.write_all(chunk)
}

fn status(mut output: impl Write, status: DiagramStatus) -> io::Result<()> {
    output.write_all(&[status as u8])
}

fn read<const N: usize>(mut input: impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
