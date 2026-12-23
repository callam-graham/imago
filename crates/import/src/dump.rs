//! Reads tables out of a database dump as PostgreSQL's own tools write it: text,
//! with each table's rows after a line `COPY schema.table (columns) FROM stdin;`.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, ensure};
use flate2::read::MultiGzDecoder;

/// A table's rows. A dump from another version may have other columns.
#[derive(Debug, Default)]
pub struct Table {
    columns: HashMap<String, usize>,
    rows: Vec<Vec<Option<String>>>,
}

#[derive(Clone, Copy)]
pub struct Row<'a> {
    table: &'a Table,
    values: &'a [Option<String>],
}

impl Table {
    pub fn rows(&self) -> impl Iterator<Item = Row<'_>> {
        self.rows.iter().map(|values| Row { table: self, values })
    }
}

impl<'a> Row<'a> {
    /// None if it is null, and if there is no such column.
    pub fn get(&self, column: &str) -> Option<&'a str> {
        self.values.get(*self.table.columns.get(column)?)?.as_deref()
    }

    pub fn text(&self, column: &str) -> String {
        self.get(column).unwrap_or_default().to_owned()
    }

    pub fn is(&self, column: &str) -> bool {
        self.get(column) == Some("t")
    }

    pub fn number<T: std::str::FromStr>(&self, column: &str) -> Option<T> {
        self.get(column)?.parse().ok()
    }
}

/// The table and the columns of a line that begins one.
fn heading(line: &str) -> Option<(String, Vec<String>)> {
    let (name, rest) = line.strip_prefix("COPY ")?.split_once(" (")?;
    let columns = rest.trim_end().strip_suffix(") FROM stdin;")?;
    let plain = |name: &str| name.trim().trim_matches('"').to_owned();
    let name = name.rsplit_once('.').map_or(name, |(_, name)| name);
    Some((plain(name), columns.split(',').map(plain).collect()))
}

/// A value, with its backslashes resolved. `\N` is null.
fn value(field: &[u8]) -> Option<String> {
    if field == b"\\N" {
        return None;
    }
    let mut out = Vec::with_capacity(field.len());
    let mut rest = field.iter().copied().peekable();
    while let Some(byte) = rest.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        // PostgreSQL writes no octal or hexadecimal numbers here, though it reads them.
        out.push(match rest.next() {
            Some(b'b') => 8,
            Some(b'f') => 12,
            Some(b'n') => b'\n',
            Some(b'r') => b'\r',
            Some(b't') => b'\t',
            Some(b'v') => 11,
            Some(other) => other,
            None => b'\\',
        });
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// Those of the tables called `wanted` that are in the dump, which may be compressed.
pub fn read(path: &Path, wanted: &[&str]) -> anyhow::Result<HashMap<String, Table>> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut magic = Vec::new();
    file.by_ref().take(5).read_to_end(&mut magic)?;
    file.seek(SeekFrom::Start(0))?;
    ensure!(
        magic != b"PGDMP",
        "{} is in PostgreSQL's custom format. Write it out as SQL first: pg_restore -f dump.sql {}",
        path.display(),
        path.display()
    );
    let input: Box<dyn Read> =
        if magic.starts_with(&[0x1f, 0x8b]) { Box::new(MultiGzDecoder::new(file)) } else { Box::new(file) };
    parse(BufReader::with_capacity(1 << 20, input), wanted)
        .with_context(|| format!("reading {}", path.display()))
}

fn parse(mut input: impl BufRead, wanted: &[&str]) -> anyhow::Result<HashMap<String, Table>> {
    let mut tables: HashMap<String, Table> = HashMap::new();
    let mut line = Vec::new();
    let next = |input: &mut dyn BufRead, line: &mut Vec<u8>| -> std::io::Result<bool> {
        line.clear();
        let read = input.read_until(b'\n', line)?;
        if line.last() == Some(&b'\n') {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
        }
        Ok(read > 0)
    };
    while next(&mut input, &mut line)? {
        if !line.starts_with(b"COPY ") {
            continue;
        }
        let Some((name, columns)) = heading(&String::from_utf8_lossy(&line)) else { continue };
        // The others are read past; one of them has a long list of numbers for each photo.
        let keep = wanted.contains(&name.as_str());
        let columns = columns.into_iter().enumerate().map(|(n, column)| (column, n)).collect();
        let mut table = Table { columns, rows: Vec::new() };
        loop {
            ensure!(next(&mut input, &mut line)?, "it ends in the middle of the table {name:?}");
            if line == b"\\." {
                break;
            }
            if keep {
                let row: Vec<_> = line.split(|b| *b == b'\t').map(value).collect();
                ensure!(row.len() == table.columns.len(), "a row of the table {name:?} is damaged");
                table.rows.push(row);
            }
        }
        // A dump of a whole server may have an empty table of that name in another database.
        if keep && tables.get(&name).is_none_or(|t| t.rows.is_empty()) {
            tables.insert(name, table);
        }
    }
    Ok(tables)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = "SET x;\nCOPY public.skipped (id) FROM stdin;\nCOPY public.pet (id) FROM stdin;\n\\.\n\
        COPY public.\"pet\" (id, \"petName\", good, legs) FROM stdin;\n\
        1\tRex\\tthe \\\\ dog\\nof Zoë\tt\t4\n2\t\\N\tf\t\\N\n\\.\nCREATE INDEX;\n";

    #[test]
    fn reads_what_is_wanted() {
        let tables = parse(DUMP.as_bytes(), &["pet"]).unwrap();
        assert_eq!(tables.len(), 1);
        let rows: Vec<Row> = tables["pet"].rows().collect();
        assert_eq!(rows[0].get("petName"), Some("Rex\tthe \\ dog\nof Zoë"));
        assert_eq!((rows[0].is("good"), rows[0].number("legs")), (true, Some(4)));
        assert_eq!(
            (rows[1].get("petName"), rows[1].is("good"), rows[1].number::<u8>("legs")),
            (None, false, None)
        );
        assert_eq!(rows[1].get("tail"), None);
    }

    #[test]
    fn a_dump_cut_short_is_an_error() {
        assert!(parse(&DUMP.as_bytes()[..DUMP.len() - 40], &["pet"]).is_err());
    }
}
