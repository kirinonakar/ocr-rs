//! Private to a single stdio worker. One anonymous file per overflowing call,
//! never a path supplied by (or exposed to) a client. Dropping it deletes it.
use super::{DEFAULT_MAX_CHARS, MAX_CHARS};
use anyhow::{Context, Result, bail, ensure};
use ocr_rs::Document;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    hash::BuildHasher,
    io::{Read, Seek, SeekFrom, Write},
    ops::Range,
};

pub(super) const MAX_BATCHES: usize = 4;
const MAX_BATCH_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Store(VecDeque<Batch>);

#[derive(Default)]
pub(super) struct Batch {
    file: Option<File>,
    docs: HashMap<String, Vec<Page>>,
}

struct Page {
    number: usize,
    markdown: Option<Range<u64>>,
    json: Option<Range<u64>>,
}

fn append(file: &mut File, bytes: &[u8]) -> Result<Range<u64>> {
    let start = file.stream_position()?;
    let end = start + bytes.len() as u64;
    ensure!(
        end <= MAX_BATCH_BYTES,
        "Temporary storage exceeds 256 MiB for this request. Use output_dir for large jobs."
    );
    file.write_all(bytes)?;
    Ok(start..end)
}

impl Batch {
    pub(super) fn save(&mut self, doc: &Document, text: bool, boxes: bool) -> Result<String> {
        let file = match &mut self.file {
            Some(file) => file,
            None => self.file.insert(tempfile::tempfile()?),
        };
        // Serialize at most one page at a time. Commit an ID only once every
        // page is readable. A failed document must not consume the remaining
        // budget or invalidate earlier documents in this batch.
        let start = file.stream_position()?;
        let mut pages = Vec::with_capacity(doc.pages.len());
        let write = doc.pages.iter().try_for_each(|page| -> Result<()> {
            pages.push(Page {
                number: page.number,
                markdown: text
                    .then(|| append(file, page.markdown().as_bytes()))
                    .transpose()?,
                json: boxes
                    .then(|| append(file, &serde_json::to_vec(page)?))
                    .transpose()?,
            });
            Ok(())
        });
        if let Err(error) = write {
            file.seek(SeekFrom::Start(start))?;
            file.set_len(start)?;
            return Err(error);
        }
        // A randomized per-batch handle, not a file name or an access token.
        let id = format!("{:016x}", self.docs.hasher().hash_one(self.docs.len()));
        self.docs.insert(id.clone(), pages);
        Ok(id)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    result_id: String,
    page_index: Option<usize>,
    format: Option<String>,
    offset: Option<u64>,
    max_chars: Option<usize>,
}

impl Store {
    pub(super) fn push(&mut self, batch: Batch) {
        if batch.docs.is_empty() {
            return;
        }
        if self.0.len() == MAX_BATCHES {
            self.0.pop_front();
        }
        self.0.push_back(batch);
    }

    pub(super) fn read(&mut self, args: Value) -> Result<Value> {
        let args: Arguments = serde_json::from_value(args)?;
        let max = args.max_chars.unwrap_or(DEFAULT_MAX_CHARS);
        ensure!(
            (1..=MAX_CHARS).contains(&max),
            "max_chars must be 1..={MAX_CHARS}"
        );
        let (file, pages) = self
            .0
            .iter_mut()
            .find_map(|b| Some((b.file.as_mut()?, b.docs.get(&args.result_id)?)))
            .context("Unknown or expired result_id for this session")?;
        let index = args.page_index.unwrap_or(1);
        ensure!(
            (1..=pages.len()).contains(&index),
            "page_index must be 1..={}",
            pages.len()
        );
        let page = &pages[index - 1];
        let format = args
            .format
            .as_deref()
            .unwrap_or(if page.markdown.is_some() {
                "markdown"
            } else {
                "json"
            });
        let range = match format {
            "markdown" => &page.markdown,
            "json" => &page.json,
            _ => bail!("format must be markdown or json"),
        }
        .as_ref()
        .context("This format was not requested during OCR")?;
        // Byte cursors avoid rescanning the entire prefix for every chunk.
        // Read up to four bytes per Unicode scalar, never into another page.
        let offset = args.offset.unwrap_or(0);
        ensure!(
            offset <= range.end - range.start,
            "offset exceeds page length"
        );
        let start = range.start + offset;
        file.seek(SeekFrom::Start(start))?;
        let mut buf = vec![0; (range.end - start).min(4 * max as u64) as usize];
        file.read_exact(&mut buf)?;
        let text = match str::from_utf8(&buf) {
            Ok(s) => s,
            Err(e) if e.error_len().is_none() => str::from_utf8(&buf[..e.valid_up_to()])?,
            Err(_) => bail!("offset is not a UTF-8 boundary"),
        };
        let len = text.char_indices().nth(max).map_or(text.len(), |(i, _)| i);
        let next = (start + (len as u64) < range.end).then_some(offset + len as u64);
        Ok(
            json!({"result_id":args.result_id,"page_index":index,"page_number":page.number,
            "processed_pages":pages.len(),"format":format,"text":&text[..len],"next_offset":next}),
        )
    }
}
