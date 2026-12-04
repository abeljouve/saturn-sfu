//! Flattened device tree reader and source printer.

use std::fmt::Write;

use crate::bail;
use crate::bytes::{be32, slice};
use crate::error::Result;

pub const MAGIC: u32 = 0xd00d_feed;

const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROP: u32 = 3;
const NOP: u32 = 4;
const END: u32 = 9;
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub props: Vec<(String, Vec<u8>)>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn prop(&self, name: &str) -> Option<&[u8]> {
        self.props
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_slice())
    }

    /// Strings of a string-list property.
    pub fn prop_strings(&self, name: &str) -> Option<Vec<String>> {
        let value = self.prop(name)?.strip_suffix(&[0])?;
        Some(
            value
                .split(|&b| b == 0)
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect(),
        )
    }

    /// First string of a string-list property.
    pub fn prop_str(&self, name: &str) -> Option<String> {
        self.prop_strings(name)?.into_iter().next()
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fdt {
    pub total_size: usize,
    pub version: u32,
    pub boot_cpuid: u32,
    /// Reserved memory ranges, as (address, size) pairs.
    pub reservations: Vec<(u64, u64)>,
    pub root: Node,
}

fn be64(buf: &[u8], off: usize) -> Result<u64> {
    Ok((u64::from(be32(buf, off)?) << 32) | u64::from(be32(buf, off + 4)?))
}

fn string_at(strings: &[u8], off: usize) -> Result<String> {
    let tail = slice(strings, off, strings.len().saturating_sub(off))?;
    match tail.iter().position(|&b| b == 0) {
        Some(end) => Ok(String::from_utf8_lossy(&tail[..end]).into_owned()),
        None => bail!("unterminated device tree string at 0x{off:x}"),
    }
}

impl Fdt {
    pub fn parse(buf: &[u8]) -> Result<Fdt> {
        let magic = be32(buf, 0)?;
        if magic != MAGIC {
            bail!("invalid device tree magic 0x{magic:08x}");
        }
        let total_size = be32(buf, 4)? as usize;
        let blob = slice(buf, 0, total_size)?;
        let structure = slice(blob, be32(blob, 8)? as usize, be32(blob, 36)? as usize)?;
        let strings = slice(blob, be32(blob, 12)? as usize, be32(blob, 32)? as usize)?;

        let mut reservations = Vec::new();
        let mut off = be32(blob, 16)? as usize;
        loop {
            let (address, size) = (be64(blob, off)?, be64(blob, off + 8)?);
            if address == 0 && size == 0 {
                break;
            }
            reservations.push((address, size));
            off += 16;
        }

        let mut stack: Vec<Node> = Vec::new();
        let mut root = None;
        let mut pos = 0usize;
        loop {
            let token = be32(structure, pos)?;
            pos += 4;
            match token {
                BEGIN_NODE => {
                    let name = string_at(structure, pos)?;
                    pos = (pos + name.len() + 1).next_multiple_of(4);
                    if stack.len() >= MAX_DEPTH {
                        bail!("device tree is nested too deeply");
                    }
                    stack.push(Node {
                        name,
                        ..Node::default()
                    });
                }
                END_NODE => {
                    let Some(node) = stack.pop() else {
                        bail!("unbalanced device tree node end");
                    };
                    match stack.last_mut() {
                        Some(parent) => parent.children.push(node),
                        None if root.is_none() => root = Some(node),
                        None => bail!("device tree has several root nodes"),
                    }
                }
                PROP => {
                    let len = be32(structure, pos)? as usize;
                    let name = string_at(strings, be32(structure, pos + 4)? as usize)?;
                    let value = slice(structure, pos + 8, len)?.to_vec();
                    pos = (pos + 8 + len).next_multiple_of(4);
                    match stack.last_mut() {
                        Some(node) => node.props.push((name, value)),
                        None => bail!("device tree property outside of a node"),
                    }
                }
                NOP => {}
                END => break,
                other => bail!("unknown device tree token 0x{other:x}"),
            }
        }
        if !stack.is_empty() {
            bail!("device tree ends inside a node");
        }
        let Some(root) = root else {
            bail!("device tree has no root node");
        };
        Ok(Fdt {
            total_size,
            version: be32(blob, 20)?,
            boot_cpuid: be32(blob, 28)?,
            reservations,
            root,
        })
    }

    /// Looks a node up by absolute path, such as `/chosen`.
    pub fn node(&self, path: &str) -> Option<&Node> {
        path.split('/')
            .filter(|part| !part.is_empty())
            .try_fold(&self.root, |node, part| node.child(part))
    }

    /// Renders the tree as device tree source.
    pub fn to_dts(&self) -> String {
        let mut out = String::from("/dts-v1/;\n\n");
        for (address, size) in &self.reservations {
            let _ = writeln!(out, "/memreserve/ 0x{address:x} 0x{size:x};");
        }
        if !self.reservations.is_empty() {
            out.push('\n');
        }
        write_node(&mut out, &self.root, 0);
        out
    }
}

/// True when the value is a list of non-empty, printable, NUL-terminated
/// strings.
fn is_string_list(value: &[u8]) -> bool {
    value.last() == Some(&0)
        && value[..value.len() - 1]
            .split(|&b| b == 0)
            .all(|s| !s.is_empty() && s.iter().all(|b| (0x20..0x7f).contains(b)))
}

fn write_value(out: &mut String, value: &[u8]) {
    if is_string_list(value) {
        let strings: Vec<String> = value[..value.len() - 1]
            .split(|&b| b == 0)
            .map(|s| {
                let text = String::from_utf8_lossy(s);
                format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
            })
            .collect();
        out.push_str(&strings.join(", "));
    } else if value.len().is_multiple_of(4) {
        let cells: Vec<String> = value
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| format!("0x{:x}", u32::from_be_bytes(*c)))
            .collect();
        let _ = write!(out, "<{}>", cells.join(" "));
    } else {
        let bytes: Vec<String> = value.iter().map(|b| format!("{b:02x}")).collect();
        let _ = write!(out, "[{}]", bytes.join(" "));
    }
}

fn write_node(out: &mut String, node: &Node, depth: usize) {
    let indent = "\t".repeat(depth);
    let name = if depth == 0 { "/" } else { node.name.as_str() };
    let _ = writeln!(out, "{indent}{name} {{");
    for (prop, value) in &node.props {
        let _ = write!(out, "{indent}\t{prop}");
        if !value.is_empty() {
            out.push_str(" = ");
            write_value(out, value);
        }
        out.push_str(";\n");
    }
    for child in &node.children {
        if !node.props.is_empty() || !std::ptr::eq(child, &node.children[0]) {
            out.push('\n');
        }
        write_node(out, child, depth + 1);
    }
    let _ = writeln!(out, "{indent}}};");
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    struct Builder {
        structure: Vec<u8>,
        strings: Vec<u8>,
    }

    impl Builder {
        fn token(&mut self, token: u32) {
            self.structure.extend_from_slice(&token.to_be_bytes());
        }

        fn begin(&mut self, name: &str) {
            self.token(BEGIN_NODE);
            self.structure.extend_from_slice(name.as_bytes());
            self.structure.push(0);
            self.structure
                .resize(self.structure.len().next_multiple_of(4), 0);
        }

        fn prop(&mut self, name: &str, value: &[u8]) {
            self.token(PROP);
            self.token(value.len() as u32);
            self.token(self.strings.len() as u32);
            self.strings.extend_from_slice(name.as_bytes());
            self.strings.push(0);
            self.structure.extend_from_slice(value);
            self.structure
                .resize(self.structure.len().next_multiple_of(4), 0);
        }
    }

    /// Builds a small blob with a `/chosen` node holding `bootargs`.
    pub(crate) fn build(bootargs: &str) -> Vec<u8> {
        let mut b = Builder {
            structure: Vec::new(),
            strings: Vec::new(),
        };
        b.begin("");
        b.prop("compatible", b"vendor,board\0vendor,soc\0");
        b.prop("#address-cells", &1u32.to_be_bytes());
        b.begin("chosen");
        b.prop("bootargs", format!("{bootargs}\0").as_bytes());
        b.token(END_NODE);
        b.begin("flash@0");
        b.prop("reg", &[0, 0, 0, 0, 0, 0, 0x10, 0]);
        b.prop("id", &[1, 2, 3]);
        b.prop("read-only", &[]);
        b.token(NOP);
        b.token(END_NODE);
        b.token(END_NODE);
        b.token(END);

        let reservations = [0u8; 16];
        let off_rsv = 40;
        let off_struct = off_rsv + reservations.len();
        let off_strings = off_struct + b.structure.len();
        let total = off_strings + b.strings.len();
        let header = [
            MAGIC,
            total as u32,
            off_struct as u32,
            off_strings as u32,
            off_rsv as u32,
            17,
            16,
            0,
            b.strings.len() as u32,
            b.structure.len() as u32,
        ];
        let mut blob: Vec<u8> = header.iter().flat_map(|w| w.to_be_bytes()).collect();
        blob.extend_from_slice(&reservations);
        blob.extend_from_slice(&b.structure);
        blob.extend_from_slice(&b.strings);
        blob
    }

    #[test]
    fn reads_nodes_and_properties() {
        let fdt = Fdt::parse(&build("console=ttyS0")).unwrap();
        assert_eq!(fdt.version, 17);
        assert_eq!(fdt.root.prop_str("compatible").unwrap(), "vendor,board");
        assert_eq!(
            fdt.root.prop_strings("compatible").unwrap(),
            ["vendor,board", "vendor,soc"]
        );
        assert_eq!(fdt.root.prop_strings("#address-cells"), None);
        let chosen = fdt.node("/chosen").unwrap();
        assert_eq!(chosen.prop_str("bootargs").unwrap(), "console=ttyS0");
        assert_eq!(fdt.node("/flash@0").unwrap().prop("id").unwrap(), [1, 2, 3]);
        assert!(fdt.node("/missing").is_none());
    }

    #[test]
    fn prints_source() {
        let dts = Fdt::parse(&build("a \"b\"")).unwrap().to_dts();
        let expected = "/dts-v1/;\n\n/ {\n\
            \tcompatible = \"vendor,board\", \"vendor,soc\";\n\
            \t#address-cells = <0x1>;\n\
            \n\
            \tchosen {\n\
            \t\tbootargs = \"a \\\"b\\\"\";\n\
            \t};\n\
            \n\
            \tflash@0 {\n\
            \t\treg = <0x0 0x1000>;\n\
            \t\tid = [01 02 03];\n\
            \t\tread-only;\n\
            \t};\n\
            };\n";
        assert_eq!(dts, expected);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(Fdt::parse(&[0u8; 64]).is_err());
        let mut blob = build("x");
        let len = blob.len();
        blob.truncate(len - 1);
        assert!(Fdt::parse(&blob).is_err());
        let mut blob = build("x");
        blob[40 + 16 + 3] = 7;
        assert!(Fdt::parse(&blob).is_err());
    }
}
