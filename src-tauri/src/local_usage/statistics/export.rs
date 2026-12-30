//! Streaming export from the same SQLite read snapshot and call projection.
//! A caller chooses a format, never a file path or a SQL limit.
use super::{query::Call, Error, Filter, Read, Result, Snapshot};
use chrono::{DateTime, Local, TimeZone};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{self, BufWriter, Write},
    path::Path,
};

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Csv,
    Json,
}

#[derive(Debug, Serialize)]
pub struct Receipt {
    pub file: String,
    pub calls: u64,
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::ExportFailed
    }
}

const HEADER: &str = "time,source,account,project,project_name,agent,model,tokens,input,output,cache_read,cache_write,reasoning,cache_in_input,complete";

fn cell(text: &str) -> String {
    // Spreadsheet parsers may ignore spaces, BOMs or control characters
    // before deciding whether a field is a formula.
    let trimmed =
        text.trim_start_matches(|c: char| c.is_whitespace() || c.is_control() || c == '\u{feff}');
    let escape = text.starts_with(['\t', '\r', '\n'])
        || trimmed.starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠']);
    format!(
        "\"{}{}\"",
        if escape { "'" } else { "" },
        text.replace('"', "\"\"")
    )
}

fn csv(writer: &mut impl Write, c: &Call) -> io::Result<()> {
    let number = |n: Option<u64>| n.map(|v| v.to_string()).unwrap_or_default();
    let optional = |v: Option<&str>| v.map(cell).unwrap_or_default();
    write!(
        writer,
        "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\r\n",
        c.time,
        cell(&c.source),
        cell(&c.account),
        optional(c.project.as_deref()),
        optional(c.project_name.as_deref()),
        optional(c.agent.as_deref()),
        cell(&c.model),
        number(c.tokens),
        number(c.input),
        number(c.output),
        number(c.cache_read),
        number(c.cache_write),
        number(c.reasoning),
        c.cache_in_input,
        c.complete
    )
}

fn write_calls(read: &Read<'_>, format: Format, writer: &mut impl Write) -> Result<u64> {
    match format {
        Format::Csv => write!(writer, "\u{feff}{HEADER}\r\n")?,
        Format::Json => writer.write_all(b"[")?,
    }
    let mut calls = 0;
    read.calls(None, |call| {
        match format {
            Format::Csv => csv(writer, &call)?,
            Format::Json => {
                if calls > 0 {
                    writer.write_all(b",")?;
                }
                serde_json::to_writer(&mut *writer, &call).map_err(|_| Error::ExportFailed)?;
            }
        }
        calls += 1;
        Ok(())
    })?;
    if matches!(format, Format::Json) {
        writer.write_all(b"]\n")?;
    }
    writer.flush()?;
    Ok(calls)
}

pub fn export(filter: Filter, snapshot: Snapshot, format: Format) -> Result<Receipt> {
    let path = super::super::state_file_path();
    export_at(&path, &filter, &snapshot, format, Local::now())
}

pub(in crate::local_usage) fn export_at<T: TimeZone>(
    path: &Path,
    filter: &Filter,
    snapshot: &Snapshot,
    format: Format,
    now: DateTime<T>,
) -> Result<Receipt> {
    let read = Read::new(path, filter, now, Some(snapshot))?;
    let dir = path.parent().ok_or(Error::ExportFailed)?.join("exports");
    fs::create_dir_all(&dir)?;
    let extension = match format {
        Format::Csv => "csv",
        Format::Json => "json",
    };
    let file = format!(
        "statistics-{}-{}.{}",
        read.calendar.days.last().ok_or(Error::Invalid)?.date,
        uuid::Uuid::new_v4(),
        extension
    );
    let destination = dir.join(&file);
    let temporary = destination.with_extension("part");
    let handle = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| {
        let mut writer = BufWriter::new(handle);
        let calls = write_calls(&read, format, &mut writer)?;
        writer.get_ref().sync_all()?;
        drop(writer);
        fs::rename(&temporary, &destination)?;
        Ok(Receipt { file, calls })
    })();
    if result.is_err() && fs::remove_file(&temporary).is_err() {
        tracing::warn!("Could not remove incomplete statistics export");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_quotes_multiline_unicode_and_neutralizes_spreadsheet_formulas() {
        assert_eq!(
            cell("项目, \"one\"\r\nline"),
            "\"项目, \"\"one\"\"\r\nline\""
        );
        for dangerous in [
            " =1+1",
            "-1",
            "+1",
            "@SUM(A1)",
            "\t=2",
            "\u{feff}@cmd",
            "＝4",
            "\rexample",
        ] {
            assert_eq!(cell(dangerous), format!("\"'{dangerous}\""));
        }
        assert_eq!(cell("项目-1"), "\"项目-1\"");
    }
}
