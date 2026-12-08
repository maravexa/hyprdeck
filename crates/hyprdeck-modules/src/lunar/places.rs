//! Headerless, UTF-8 TSV, byte-sorted on (kind, canonical key). Data is local;
//! the worker seeks in the file rather than loading the postal database into RAM.
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, mpsc},
};

pub(super) const LIMIT: usize = 6;
const LINE_MAX: usize = 2048;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Place {
    pub label: String,
    pub coords: (f64, f64),
    pub zone: Option<String>,
}

impl Place {
    pub fn coordinates(lat: f64, lon: f64) -> Option<(f64, f64)> {
        ((-90.0..=90.).contains(&lat) && (-180.0..=180.).contains(&lon)).then_some((lat, lon))
    }
}

pub(super) fn city_key(query: &str) -> String {
    query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn postal_key(query: &str) -> String {
    query
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

// Country qualifiers disambiguate overlapping codes without duplicating the
// global postal table. Accept both "14564 US" and "US 14564".
fn postal_query(query: &str) -> (&str, Option<&str>) {
    let cc = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic());
    let contains_digit = |s: &str| s.bytes().any(|b| b.is_ascii_digit());
    if let Some((code, country)) = query.rsplit_once(char::is_whitespace)
        && cc(country)
        && contains_digit(code)
    {
        return (code.trim_end_matches([',', ' ']), Some(country));
    }
    if let Some((country, code)) = query.split_once(char::is_whitespace)
        && cc(country)
        && contains_digit(code)
    {
        return (code.trim(), Some(country));
    }
    (query, None)
}

pub(super) fn path_override(override_path: Option<&str>) -> Option<PathBuf> {
    if let Some(path) = override_path.map(str::trim).filter(|s| !s.is_empty()) {
        let path = PathBuf::from(path);
        if let Ok(rest) = path.strip_prefix("~") {
            return std::env::var_os("HOME").map(|home| PathBuf::from(home).join(rest));
        }
        return Some(path);
    }
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
        .map(|p| p.join("hyprdeck/places.tsv"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SearchError {
    Missing,
    Unreadable,
}

pub(super) type Results = Result<Vec<Place>, SearchError>;

struct Request {
    query: String,
    reply: mpsc::Sender<Results>,
}

pub(super) fn search(path: &Path, query: &str) -> Option<mpsc::Receiver<Results>> {
    static WORKERS: OnceLock<Mutex<HashMap<PathBuf, mpsc::Sender<Request>>>> = OnceLock::new();
    let mut workers = WORKERS.get_or_init(Default::default).lock().ok()?;
    let (reply, results) = mpsc::channel();
    let request = Request {
        query: query.into(),
        reply,
    };
    if let Some(handle) = workers.get(path) {
        match handle.send(request) {
            Ok(()) => return Some(results),
            Err(error) => {
                // Recover if a previously cached worker disappeared.
                workers.remove(path);
                return start_worker(&mut workers, path, error.0, results);
            }
        }
    }
    start_worker(&mut workers, path, request, results)
}

fn start_worker(
    workers: &mut HashMap<PathBuf, mpsc::Sender<Request>>,
    path: &Path,
    request: Request,
    results: mpsc::Receiver<Results>,
) -> Option<mpsc::Receiver<Results>> {
    // Configuration normally has one path. Bound obsolete worker handles in
    // case the settings are changed many times in a single panel session.
    if workers.len() >= 4 {
        workers.clear();
    }
    let (tx, rx) = mpsc::channel();
    tx.send(request).ok()?;
    let p = path.to_owned();
    std::thread::Builder::new()
        .name("hyprdeck-places".into())
        .spawn(move || {
            let mut file = None;
            while let Ok(Request { query, reply }) = rx.recv() {
                if file.is_none() {
                    match PlaceFile::open(&p) {
                        Ok(open) => file = Some(open),
                        Err(e) => {
                            let kind = if e.kind() == io::ErrorKind::NotFound {
                                SearchError::Missing
                            } else {
                                SearchError::Unreadable
                            };
                            let _ = reply.send(Err(kind));
                            continue;
                        }
                    }
                }
                let found = file.as_mut().unwrap().find(&query);
                if found.is_err() {
                    file = None;
                }
                let _ = reply.send(found.map_err(|_| SearchError::Unreadable));
            }
        })
        .ok()?;
    workers.insert(path.to_owned(), tx);
    Some(results)
}

struct PlaceFile {
    file: BufReader<File>,
    len: u64,
    line: String,
}

impl PlaceFile {
    fn open(path: &Path) -> io::Result<Self> {
        // Check before opening so accidental pipes/devices never block or
        // masquerade as a dataset.
        if !std::fs::metadata(path)?.is_file() {
            return Err(bad_tsv());
        }
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self {
            file: BufReader::new(file),
            len,
            line: String::with_capacity(256),
        })
    }

    /// Start of the line containing this byte, even if it is in a UTF-8 codepoint.
    fn line_start(&self, mut byte: u64) -> io::Result<u64> {
        let mut chunk = [0; 512];
        let mut scanned = 0;
        while byte > 0 && scanned < LINE_MAX {
            let size = byte.min(chunk.len() as u64) as usize;
            byte -= size as u64;
            self.file
                .get_ref()
                .read_exact_at(&mut chunk[..size], byte)?;
            if let Some(i) = chunk[..size].iter().rposition(|c| *c == b'\n') {
                return Ok(byte + i as u64 + 1);
            }
            scanned += size;
        }
        if byte == 0 { Ok(0) } else { Err(bad_tsv()) }
    }

    fn read(&mut self, start: u64) -> io::Result<u64> {
        self.file.seek(SeekFrom::Start(start))?;
        self.line.clear();
        let n = self
            .file
            .by_ref()
            .take((LINE_MAX + 1) as u64)
            .read_line(&mut self.line)?;
        if n == 0 || n > LINE_MAX {
            return Err(bad_tsv());
        }
        Ok(start + n as u64)
    }

    // File seek keeps memory use constant with the number of records.
    fn lower_bound(&mut self, prefix: &str) -> io::Result<u64> {
        let (mut lo, mut hi) = (0, self.len);
        while lo < hi {
            let start = self.line_start(lo + (hi - lo) / 2)?;
            let end = self.read(start)?;
            let key = record_key(&self.line).ok_or_else(bad_tsv)?;
            if key < prefix {
                lo = end;
            } else {
                hi = start;
            }
        }
        Ok(lo)
    }

    fn prefix(
        &mut self,
        target: &str,
        out: &mut Vec<Place>,
        country: Option<&str>,
    ) -> io::Result<()> {
        let mut offset = self.lower_bound(target)?;
        // Bound even the duplicate/invalid-row scan. More specific queries
        // can always disambiguate results beyond the shortlist.
        for _ in 0..128 {
            if offset >= self.len || out.len() == LIMIT {
                break;
            }
            offset = self.read(offset)?;
            if !record_key(&self.line)
                .ok_or_else(bad_tsv)?
                .starts_with(target)
            {
                break;
            }
            if let Some(row) = parse(&self.line)
                && country.is_none_or(|wanted| {
                    row.label
                        .rsplit_once(',')
                        .is_some_and(|(_, cc)| cc.trim().eq_ignore_ascii_case(wanted))
                })
                && !out.contains(&row)
            {
                out.push(row);
            }
        }
        Ok(())
    }

    fn find(&mut self, query: &str) -> io::Result<Vec<Place>> {
        let mut results = Vec::with_capacity(LIMIT);
        let city = city_key(query);
        let (code, country) = postal_query(query);
        let postal = postal_key(code);
        let looks_postal = postal.len() >= 2 && postal.bytes().any(|c| c.is_ascii_digit());
        if looks_postal {
            self.prefix(&format!("postal\t{postal}"), &mut results, country)?;
        }
        if !city.is_empty() && results.len() < LIMIT {
            self.prefix(&format!("city\t{city}"), &mut results, None)?;
        }
        Ok(results)
    }
}

fn bad_tsv() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid places.tsv record")
}

fn record_key(line: &str) -> Option<&str> {
    let (kind, rest) = line.split_once('\t')?;
    let (key, _) = rest.split_once('\t')?;
    Some(&line[..kind.len() + 1 + key.len()])
}

fn parse(line: &str) -> Option<Place> {
    let mut fields = line.trim_end_matches(['\r', '\n']).split('\t');
    let _ = fields.next()?;
    let _ = fields.next()?;
    let label = fields.next()?.trim();
    if label.is_empty() {
        return None;
    }
    let coords = Place::coordinates(fields.next()?.parse().ok()?, fields.next()?.parse().ok()?)?;
    let zone = fields
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(Place {
        label: label.chars().take(120).collect(),
        coords,
        zone,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::{
        fmt::Write as _,
        sync::atomic::{AtomicUsize, Ordering},
    };

    pub(crate) struct Fixture(pub(crate) PathBuf);

    impl Fixture {
        pub fn new() -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "hyprdeck-places-{}-{}.tsv",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let mut tsv = String::new();
            for i in 0..900 {
                writeln!(tsv, "city\tcity-{i:04}\tCity {i}, US\t40\t-70\t").unwrap();
            }
            tsv.push_str(concat!(
                "city\tlondon\tLondon, England, GB\t51.5074\t-0.1278\tEurope/London\n",
                "city\tlondon, gb\tLondon, England, GB\t51.5074\t-0.1278\tEurope/London\n",
                "city\tspringfield\tSpringfield, Missouri, US\t37.2\t-93.3\tAmerica/Chicago\n",
                "city\tspringfield\tSpringfield, Massachusetts, US\t42.1\t-72.6\tAmerica/New_York\n",
                "city\ttromso\tTromsø, NO\t69.65\t18.96\tEurope/Oslo\n",
                "city\ttromsø\tTromsø, NO\t69.65\t18.96\tEurope/Oslo\n",
                "postal\t14564\tVictor, New York, US\t42.98\t-77.41\tAmerica/New_York\n",
                "postal\t14564\tExample, DE\t52.29\t13.04\tEurope/Berlin\n",
                "postal\tk1a0b1\tOttawa, Ontario, CA\t45.42\t-75.7\tAmerica/Toronto\n",
                "postal\tsw1a1aa\tLondon, Westminster, GB\t51.50\t-0.14\t"
            ));
            std::fs::write(&path, tsv).unwrap();
            Self(path)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn binary_seeks_resolve_aliases_unicode_qualified_places_and_exact_postal_codes() {
        let data = Fixture::new();
        let mut file = PlaceFile::open(&data.0).unwrap();
        let find = |file: &mut PlaceFile, query| file.find(query).unwrap();
        assert_eq!(find(&mut file, "CITY").len(), LIMIT);
        assert_eq!(find(&mut file, "city-0000")[0].label, "City 0, US");
        assert_eq!(find(&mut file, "city-0899")[0].label, "City 899, US");
        assert_eq!(
            find(&mut file, "  LONDON,   GB ")[0].label,
            "London, England, GB"
        );
        assert_eq!(find(&mut file, "london").len(), 1, "alias dedup");
        assert_eq!(find(&mut file, "TROMSØ"), find(&mut file, "tromso"));
        assert_eq!(find(&mut file, "Springfield").len(), 2);
        assert_eq!(find(&mut file, "14564").len(), 2);
        assert_eq!(find(&mut file, "14564 US")[0].label, "Victor, New York, US");
        assert_eq!(find(&mut file, "DE 14564")[0].label, "Example, DE");
        assert_eq!(
            find(&mut file, "K1A-0B1")[0].zone.as_deref(),
            Some("America/Toronto")
        );
        assert_eq!(find(&mut file, "SW1A 1AA")[0].zone, None);
        assert!(find(&mut file, "Zzzz").is_empty());
    }
}
