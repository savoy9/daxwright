use alloc::{collections::BTreeMap, string::String, vec, vec::Vec};
use dax_tmdl::Position;

/// Between checkpoints each byte advances exactly one UTF-16 column.
#[derive(Clone, Debug)]
pub struct Positions(Vec<(usize, Position)>);

impl Positions {
    pub fn new(text: &str) -> Self {
        let mut position = Position { line: 1, column: 1 };
        let mut points = vec![(0, position)];
        for (i, ch) in text.char_indices() {
            match ch {
                '\u{feff}' if i == 0 => (),
                '\r' if text.as_bytes().get(i + 1) == Some(&b'\n') => (),
                '\r' | '\n' => {
                    position.line += 1;
                    position.column = 1;
                }
                _ if ch.is_ascii() => {
                    position.column += 1;
                    continue;
                }
                _ => position.column += ch.len_utf16(),
            }
            points.push((i + ch.len_utf8(), position));
        }
        Self(points)
    }

    pub fn at(&self, byte: usize) -> Position {
        let i = self.0.partition_point(|(offset, _)| *offset <= byte);
        let (offset, mut position) = self.0[i - 1];
        position.column += byte - offset;
        position
    }
}

#[derive(Clone, Debug)]
pub struct FileIndex {
    pub positions: Positions,
    pub(crate) owners: BTreeMap<usize, Option<Declaration>>,
}

#[derive(Clone, Debug)]
pub struct Declaration {
    pub kind: String,
    pub name: String,
    pub table: Option<String>,
}

impl FileIndex {
    pub fn new(text: &str) -> Self {
        Self {
            positions: Positions::new(text),
            owners: BTreeMap::new(),
        }
    }

    pub fn owner(&self, byte: usize) -> Option<&Declaration> {
        self.owners.range(..=byte).next_back()?.1.as_ref()
    }
}
