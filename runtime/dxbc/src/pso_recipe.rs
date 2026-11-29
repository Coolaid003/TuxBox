//! Recipes written by the provider's `TUXBOX_RECORD_PSOS`.
//!
//! A record names the files a replay needs and where each stage's bytecode
//! pointer sits in the subobject stream. The provider writes it; nothing here
//! touches a device, so the format can be checked on any host.
//!
//! Graphics recipe:
//!
//! ```text
//! size 1234
//! stage VS 96 vs.bin 512
//! stage PS 240 ps.bin 768
//! ```
//!
//! Compute recipe:
//!
//! ```text
//! compute
//! node_mask 0
//! flags 0
//! shader cs.bin 4096
//! root ../roots/<digest>.bin
//! ```

/// One stage's bytecode inside a recorded stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage {
    /// `VS`, `PS`, `DS`, `HS`, `GS`, `CS`, `AS` or `MS`.
    pub name: String,
    /// Byte offset of the `D3D12_SHADER_BYTECODE` in the stream.
    pub offset: usize,
    /// File holding the bytecode, relative to the recipe.
    pub file: String,
    pub len: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recipe {
    Graphics {
        /// `SizeInBytes` of the recorded stream.
        size: u32,
        stages: Vec<Stage>,
    },
    Compute {
        node_mask: u32,
        flags: i32,
        shader: Stage,
        /// The title's own bytecode, when the record kept it. Preparation
        /// translates this with the current translator, so a record outlives a
        /// translator rebuild; `shader` is what that translator emitted when the
        /// record was written.
        guest: Option<Stage>,
        /// The root signature's serialized bytes, when the run created it.
        root: Option<String>,
    },
}

/// Parse a recipe. Rejects a stream whose stage pointer would fall outside it,
/// since a replay would otherwise write past the buffer it allocates.
pub fn parse(text: &str) -> Result<Recipe, String> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some(first) = lines.next() else {
        return Err("empty recipe".into());
    };
    if first == "compute" {
        let mut node_mask = None;
        let mut flags = None;
        let mut shader = None;
        let mut guest = None;
        let mut root = None;
        for line in lines {
            let mut parts = line.split_whitespace();
            match parts.next() {
                Some("node_mask") => node_mask = Some(number(parts.next(), "node_mask")? as u32),
                Some("flags") => flags = Some(number(parts.next(), "flags")? as i32),
                Some("shader") => {
                    let file = parts.next().ok_or("shader needs a file")?.to_owned();
                    let len = number(parts.next(), "shader length")? as usize;
                    shader = Some(Stage { name: "CS".into(), offset: 0, file, len });
                }
                Some("guest") => {
                    let file = parts.next().ok_or("guest needs a file")?.to_owned();
                    let len = number(parts.next(), "guest length")? as usize;
                    guest = Some(Stage { name: "CS".into(), offset: 0, file, len });
                }
                Some("root") => root = Some(parts.next().ok_or("root needs a file")?.to_owned()),
                Some(other) => return Err(format!("unknown compute field {other}")),
                None => {}
            }
        }
        return Ok(Recipe::Compute {
            node_mask: node_mask.ok_or("compute recipe without node_mask")?,
            flags: flags.ok_or("compute recipe without flags")?,
            shader: shader.ok_or("compute recipe without a shader")?,
            guest,
            root,
        });
    }
    let mut parts = first.split_whitespace();
    if parts.next() != Some("size") {
        return Err(format!("expected size or compute, found {first}"));
    }
    let size = number(parts.next(), "size")?;
    if size == 0 || size > 64 << 20 {
        return Err(format!("stream size {size} is out of range"));
    }
    let mut stages = Vec::new();
    for line in lines {
        let mut parts = line.split_whitespace();
        if parts.next() != Some("stage") {
            return Err(format!("unknown graphics field {line}"));
        }
        let name = parts.next().ok_or("stage needs a name")?.to_owned();
        let offset = number(parts.next(), "stage offset")? as usize;
        let file = parts.next().ok_or("stage needs a file")?.to_owned();
        let len = number(parts.next(), "stage length")? as usize;
        if offset.checked_add(8).is_none_or(|end| end > size as usize) {
            return Err(format!("stage {name} at {offset} does not fit a {size}-byte stream"));
        }
        stages.push(Stage { name, offset, file, len });
    }
    if stages.is_empty() {
        return Err("graphics recipe without stages".into());
    }
    Ok(Recipe::Graphics { size: size as u32, stages })
}

fn number(value: Option<&str>, what: &str) -> Result<u64, String> {
    value
        .ok_or_else(|| format!("{what} is missing"))?
        .parse()
        .map_err(|_| format!("{what} is not a number"))
}

#[cfg(test)]
#[path = "tests/pso_recipe.rs"]
mod tests;
