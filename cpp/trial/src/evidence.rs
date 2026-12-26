//! What the processes of a test run left: which places each test reached.

use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Static initialization, suite set-up, anything between tests
    Outside,
    Test,
    End,
}

#[derive(Clone, Debug)]
pub struct Record {
    pub kind: Kind,
    pub name: String,
    pub wall: u64,
    pub cpu: u64,
    pub hits: Vec<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct Process {
    pub directory: String,
    pub arguments: Vec<String>,
    pub records: Vec<Record>,
    /// 1 GoogleTest, 2 Catch2, 3 doctest, 4 Unity, 0 none of them
    pub framework: u32,
}

pub fn read(directory: &Path) -> Vec<Process> {
    let mut out = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(directory).into_iter().flatten().flatten().map(|e| e.path()).collect();
    files.sort();
    for file in files {
        let Ok(bytes) = std::fs::read(&file) else { continue };
        let mut process = Process::default();
        let mut at = 0;
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let long = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        while at + 32 <= bytes.len() {
            let (kind, length, count) = (word(at), word(at + 4) as usize, word(at + 8) as usize);
            let (wall, cpu) = (long(at + 16), long(at + 24));
            process.framework = process.framework.max(word(at + 12));
            at += 32;
            if at + length + count * 4 > bytes.len() {
                break;
            }
            let name = String::from_utf8_lossy(&bytes[at..at + length]).to_string();
            at += length;
            let hits = (0..count).map(|i| word(at + i * 4)).collect();
            at += count * 4;
            match kind {
                0 => process.directory = name,
                1 => process.arguments.push(name),
                k => process.records.push(Record { kind: if k == 3 { Kind::Test } else if k == 4 { Kind::End } else { Kind::Outside }, name, wall, cpu, hits }),
            }
        }
        out.push(process);
    }
    out
}
