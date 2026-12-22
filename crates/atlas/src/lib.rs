//! Read the Zoe Atlas modules (the zoe-atlas repository's docs/spec.md): an atlas (`ModDrv=ZoeAtlas`: places,
//! features and their shapes, routes, and the verses that name each place) and a basemap (`ModDrv=ZoeBasemap`: map
//! tiles in an MBTiles file).
//!
//! An atlas is small (a few MB), so it is read into memory whole when opened, except for the mentions, which are
//! looked up by chapter, and the context articles.

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use scripture::{Book, Ref};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// The newest `AtlasSchema` this reads.
pub const SCHEMA: u32 = 1;

/// How sure the identification (or mention) is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Confidence {
    Certain,
    Probable,
    Possible,
    Doubtful,
}

impl Confidence {
    fn parse(s: &str) -> Confidence {
        match s {
            "certain" => Confidence::Certain,
            "probable" => Confidence::Probable,
            "possible" => Confidence::Possible,
            _ => Confidence::Doubtful,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Confidence::Certain => "certain",
            Confidence::Probable => "probable",
            Confidence::Possible => "possible",
            Confidence::Doubtful => "doubtful",
        }
    }
}

/// What a border shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// As the text describes it.
    Described,
    /// As historians reconstruct the land held.
    Held,
}

/// A citation of a source.
#[derive(Clone, Debug, Default)]
pub struct Cite {
    pub source: String,
    pub page: Option<String>,
    pub note: Option<String>,
    pub confidence: Option<Confidence>,
}

/// A cited work.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub id: String,
    pub title: String,
    pub authors: Vec<String>,
    pub year: Option<i64>,
    pub license: Option<String>,
    pub url: Option<String>,
}

impl Source {
    /// One line, as a reference list has it.
    pub fn citation(&self) -> String {
        let mut s = String::new();
        if !self.authors.is_empty() {
            s.push_str(&self.authors.join(", "));
            s.push_str(", ");
        }
        s.push_str(&self.title);
        if let Some(y) = self.year {
            s.push_str(&format!(" ({y})"));
        }
        if let Some(l) = &self.license {
            s.push_str(&format!(" \u{b7} {l}"));
        }
        s
    }
}

/// A span of years; either end may be open. Approximate dates reach a little further (25 years) when asked whether
/// they cover a year.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dates {
    pub from: Option<i32>,
    pub to: Option<i32>,
    pub approximate: bool,
}

impl Dates {
    pub fn is_set(&self) -> bool {
        self.from.is_some() || self.to.is_some()
    }

    pub fn covers(&self, year: i32) -> bool {
        let slack = if self.approximate { 25 } else { 0 };
        self.from.is_none_or(|f| year >= f - slack) && self.to.is_none_or(|t| year <= t + slack)
    }

    /// As words: `c. 140 BC – 63 BC`.
    pub fn words(&self) -> String {
        let y = |y: i32| if y < 0 { format!("{} BC", -y) } else { format!("AD {y}") };
        let c = if self.approximate { "c. " } else { "" };
        match (self.from, self.to) {
            (Some(f), Some(t)) => format!("{c}{} \u{2013} {}", y(f), y(t)),
            (Some(f), None) => format!("from {c}{}", y(f)),
            (None, Some(t)) => format!("until {c}{}", y(t)),
            (None, None) => String::new(),
        }
    }
}

/// A run of verses, which may cross chapters and books.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Passage {
    pub start: Ref,
    pub end: Ref,
}

impl Passage {
    /// `Josh.18.11-Josh.18.20`, or one verse.
    pub fn parse(s: &str) -> Option<Passage> {
        let one = |s: &str| -> Option<Ref> {
            let mut p = s.split('.');
            let book = Book::from_osis(p.next()?)?;
            let chapter = p.next()?.parse().ok()?;
            let verse = p.next().map(str::parse).transpose().ok()?.unwrap_or(1);
            Some(Ref { book, chapter, verse })
        };
        match s.split_once('-') {
            Some((a, b)) => Some(Passage { start: one(a)?, end: one(b)? }),
            None => one(s).map(|r| Passage { start: r, end: r }),
        }
    }

    pub fn contains(&self, r: Ref) -> bool {
        self.start <= r && r <= self.end
    }

    pub fn label(&self) -> String {
        let one = |r: Ref| format!("{} {}:{}", r.book.name(), r.chapter, r.verse);
        if self.start == self.end { one(self.start) } else if self.start.book == self.end.book && self.start.chapter == self.end.chapter {
            format!("{}\u{2013}{}", one(self.start), self.end.verse)
        } else {
            format!("{} \u{2013} {}", one(self.start), one(self.end))
        }
    }
}

/// A point, a line or an area, in longitude and latitude.
#[derive(Clone, Debug)]
pub enum Geom {
    Point(f64, f64),
    /// One or more lines.
    Lines(Vec<Vec<(f64, f64)>>),
    /// One or more polygons, each its outer ring then its holes.
    Areas(Vec<Vec<Vec<(f64, f64)>>>),
}

impl Geom {
    fn from_geojson(v: &Value) -> Option<Geom> {
        let pt = |c: &Value| -> Option<(f64, f64)> { Some((c.get(0)?.as_f64()?, c.get(1)?.as_f64()?)) };
        let line = |c: &Value| -> Option<Vec<(f64, f64)>> { c.as_array()?.iter().map(pt).collect() };
        let poly = |c: &Value| -> Option<Vec<Vec<(f64, f64)>>> { c.as_array()?.iter().map(line).collect() };
        let c = v.get("coordinates")?;
        Some(match v.get("type")?.as_str()? {
            "Point" => {
                let (x, y) = pt(c)?;
                Geom::Point(x, y)
            }
            "MultiPoint" => {
                let (x, y) = pt(c.get(0)?)?;
                Geom::Point(x, y)
            }
            "LineString" => Geom::Lines(vec![line(c)?]),
            "MultiLineString" => Geom::Lines(c.as_array()?.iter().map(line).collect::<Option<_>>()?),
            "Polygon" => Geom::Areas(vec![poly(c)?]),
            "MultiPolygon" => Geom::Areas(c.as_array()?.iter().map(poly).collect::<Option<_>>()?),
            _ => return None,
        })
    }

    /// A point to put a label or a marker at: the point itself, the middle of a line, the middle of the
    /// largest area's bounds.
    pub fn anchor(&self) -> (f64, f64) {
        match self {
            Geom::Point(x, y) => (*x, *y),
            Geom::Lines(ls) => {
                let l = ls.iter().max_by_key(|l| l.len()).map(Vec::as_slice).unwrap_or(&[]);
                l.get(l.len() / 2).copied().unwrap_or((0.0, 0.0))
            }
            Geom::Areas(ps) => {
                let ring = ps.iter().filter_map(|p| p.first()).max_by_key(|r| r.len()).map(Vec::as_slice).unwrap_or(&[]);
                let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
                for &(x, y) in ring {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
                ((x0 + x1) / 2.0, (y0 + y1) / 2.0)
            }
        }
    }

    /// Whether a point is inside one of its areas (even-odd, holes included).
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let Geom::Areas(ps) = self else { return false };
        ps.iter().any(|rings| {
            let mut inside = false;
            for ring in rings {
                let n = ring.len();
                for i in 0..n {
                    let (xi, yi) = ring[i];
                    let (xj, yj) = ring[(i + n - 1) % n];
                    if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
                        inside = !inside;
                    }
                }
            }
            inside
        })
    }
}

#[derive(Clone, Debug)]
pub struct Name {
    pub name: String,
    pub strongs: Vec<String>,
    pub original: Option<String>,
    pub spellings: Option<String>,
    pub dates: Dates,
    pub note: Option<String>,
}

/// One proposal of where a place is.
#[derive(Clone, Debug)]
pub struct Identification {
    /// Index into [`Atlas::features`].
    pub feature: usize,
    pub confidence: Confidence,
    /// `in`, `near`, `along`, `on`, `around`: where the place is relative to the feature, when not at it.
    pub relation: Option<String>,
    pub radius_m: Option<f64>,
    pub dates: Dates,
    /// The verses whose mentions mean this site (none: any).
    pub passages: Vec<Passage>,
    pub sources: Vec<Cite>,
}

#[derive(Clone, Debug)]
pub struct Place {
    pub id: String,
    pub name: String,
    pub names: Vec<Name>,
    pub identifications: Vec<Identification>,
    pub tags: Vec<String>,
    pub properties: Vec<(String, String)>,
    pub sources: Vec<Cite>,
    /// How many verses name it.
    pub mentions: usize,
}

impl Place {
    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// The identifications that say where the place is in a verse: those scoped to a passage holding the verse, else
    /// those scoped to none, else all of them.
    pub fn located_in(&self, verse: Ref) -> Vec<&Identification> {
        let scoped: Vec<_> = self.identifications.iter().filter(|i| i.passages.iter().any(|p| p.contains(verse))).collect();
        if !scoped.is_empty() {
            return scoped;
        }
        let open: Vec<_> = self.identifications.iter().filter(|i| i.passages.is_empty()).collect();
        if open.is_empty() { self.identifications.iter().collect() } else { open }
    }

    /// The identifications for a year (those dated to cover it, and the undated), or all with no year; the best first.
    pub fn located_at(&self, year: Option<i32>) -> Vec<&Identification> {
        let fits: Vec<_> = self.identifications.iter().filter(|i| year.is_none_or(|y| !i.dates.is_set() || i.dates.covers(y))).collect();
        if fits.is_empty() { self.identifications.iter().collect() } else { fits }
    }
}

#[derive(Clone, Debug)]
pub struct Shape {
    pub geom: Geom,
    pub basis: Option<Basis>,
    pub dates: Dates,
    pub verses: Vec<Passage>,
    pub sources: Vec<Cite>,
    /// (min lon, min lat, max lon, max lat)
    pub bbox: (f64, f64, f64, f64),
}

#[derive(Clone, Debug)]
pub struct Feature {
    pub id: String,
    pub name: String,
    pub tags: Vec<String>,
    pub properties: Vec<(String, String)>,
    pub shapes: Vec<Shape>,
}

impl Feature {
    /// The shapes for a year: dated ones that cover it and the undated; with no year, the undated ones, or the
    /// latest dated one if there are none.
    pub fn shapes_at(&self, year: Option<i32>) -> Vec<&Shape> {
        match year {
            Some(y) => self.shapes.iter().filter(|s| !s.dates.is_set() || s.dates.covers(y)).collect(),
            None => {
                let undated: Vec<_> = self.shapes.iter().filter(|s| !s.dates.is_set()).collect();
                if !undated.is_empty() {
                    return undated;
                }
                self.shapes.iter().max_by_key(|s| s.dates.to.or(s.dates.from).unwrap_or(i32::MIN)).into_iter().collect()
            }
        }
    }

    /// Where to mark it: its first shape's anchor.
    pub fn anchor(&self) -> Option<(f64, f64)> {
        self.shapes.first().map(|s| s.geom.anchor())
    }
}

#[derive(Clone, Debug)]
pub struct Stop {
    pub place: usize,
    pub verse: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Alternative {
    pub id: String,
    pub name: String,
    pub confidence: Option<Confidence>,
    pub sources: Vec<Cite>,
    pub path: Option<Geom>,
    pub stops: Vec<Stop>,
}

#[derive(Clone, Debug)]
pub struct Route {
    pub id: String,
    pub name: String,
    pub tags: Vec<String>,
    pub passages: Vec<Passage>,
    pub dates: Dates,
    pub properties: Vec<(String, String)>,
    pub alternatives: Vec<Alternative>,
}

/// A verse naming a place.
#[derive(Clone, Debug)]
pub struct Mention {
    pub verse: u16,
    /// Index into [`Atlas::places`].
    pub place: usize,
    pub strongs: Option<String>,
    pub occurrence: Option<u32>,
    pub word: Option<String>,
    /// Set when it is not certain which place the verse means.
    pub confidence: Option<Confidence>,
    pub note: Option<String>,
}

pub struct Atlas {
    db: Connection,
    pub version: String,
    pub places: Vec<Place>,
    pub features: Vec<Feature>,
    pub routes: Vec<Route>,
    pub sources: HashMap<String, Source>,
    pub tags: Vec<(String, String)>,
    place_index: HashMap<String, usize>,
    feature_index: HashMap<String, usize>,
    replaced: HashMap<String, String>,
}

fn json(s: Option<String>) -> Value {
    s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn props(v: &Value) -> Vec<(String, String)> {
    v.as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))).collect())
        .unwrap_or_default()
}

fn cites(v: &Value) -> Vec<Cite> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|c| Cite {
                    source: c.get("source").and_then(Value::as_str).unwrap_or_default().to_string(),
                    page: c.get("page").and_then(Value::as_str).map(String::from),
                    note: c.get("note").and_then(Value::as_str).map(String::from),
                    confidence: c.get("confidence").and_then(Value::as_str).map(Confidence::parse),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn passages(v: &Value) -> Vec<Passage> {
    strings(v).iter().filter_map(|s| Passage::parse(s)).collect()
}

fn dates(from: Option<i64>, to: Option<i64>, approximate: Option<i64>) -> Dates {
    Dates { from: from.map(|v| v as i32), to: to.map(|v| v as i32), approximate: approximate.unwrap_or(0) != 0 }
}

type Res<T> = Result<T, String>;

fn err(e: rusqlite::Error) -> String {
    e.to_string()
}

impl Atlas {
    pub fn open(path: &Path) -> Res<Atlas> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(err)?;
        let meta = |k: &str| -> Option<String> { db.query_row("SELECT value FROM meta WHERE key = ?", [k], |r| r.get(0)).optional().ok().flatten() };
        let schema: u32 = meta("schema").and_then(|s| s.parse().ok()).unwrap_or(0);
        if schema > SCHEMA {
            return Err(format!("this atlas is schema {schema}; this version of the app reads up to {SCHEMA}"));
        }
        let version = meta("version").unwrap_or_default();

        let mut sources = HashMap::new();
        {
            let mut q = db.prepare("SELECT id, csl FROM source").map_err(err)?;
            let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).map_err(err)?;
            for row in rows {
                let (id, csl) = row.map_err(err)?;
                let v = json(csl);
                let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
                sources.insert(id.clone(), Source {
                    id,
                    title: s("title").unwrap_or_default(),
                    authors: strings(v.get("author").unwrap_or(&Value::Null)),
                    year: v.get("issued").and_then(Value::as_i64),
                    license: s("license"),
                    url: s("URL"),
                });
            }
        }
        let tags = {
            let mut q = db.prepare("SELECT name, meaning FROM tag ORDER BY name").map_err(err)?;
            q.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).map_err(err)?.collect::<Result<Vec<_>, _>>().map_err(err)?
        };

        // features and their shapes
        let mut features = Vec::new();
        let mut feature_index = HashMap::new();
        {
            let mut q = db.prepare("SELECT id, name, tags, properties FROM feature ORDER BY id").map_err(err)?;
            let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get(2)?, r.get(3)?))).map_err(err)?;
            for row in rows {
                let (id, name, tags, properties) = row.map_err(err)?;
                feature_index.insert(id.clone(), features.len());
                features.push(Feature { name: name.unwrap_or_else(|| id.clone()), id, tags: strings(&json(tags)), properties: props(&json(properties)), shapes: Vec::new() });
            }
            let mut q = db
                .prepare("SELECT feature, geometry, basis, from_year, to_year, approximate, verses, sources, min_lon, min_lat, max_lon, max_lat FROM shape ORDER BY feature, ord")
                .map_err(err)?;
            let mut rows = q.query([]).map_err(err)?;
            while let Some(r) = rows.next().map_err(err)? {
                let fid: String = r.get(0).map_err(err)?;
                let Some(&fi) = feature_index.get(&fid) else { continue };
                let Some(geom) = Geom::from_geojson(&json(r.get(1).map_err(err)?)) else { continue };
                let basis = match r.get::<_, Option<String>>(2).map_err(err)?.as_deref() {
                    Some("described") => Some(Basis::Described),
                    Some("held") => Some(Basis::Held),
                    _ => None,
                };
                features[fi].shapes.push(Shape {
                    geom,
                    basis,
                    dates: dates(r.get(3).map_err(err)?, r.get(4).map_err(err)?, r.get(5).map_err(err)?),
                    verses: passages(&json(r.get(6).map_err(err)?)),
                    sources: cites(&json(r.get(7).map_err(err)?)),
                    bbox: (r.get(8).map_err(err)?, r.get(9).map_err(err)?, r.get(10).map_err(err)?, r.get(11).map_err(err)?),
                });
            }
        }

        // places, their names and identifications
        let mut places = Vec::new();
        let mut place_index = HashMap::new();
        let mut replaced = HashMap::new();
        {
            let mut q = db.prepare("SELECT id, name, replaced_by, tags, properties, sources FROM place ORDER BY id").map_err(err)?;
            let mut rows = q.query([]).map_err(err)?;
            while let Some(r) = rows.next().map_err(err)? {
                let id: String = r.get(0).map_err(err)?;
                if let Some(to) = r.get::<_, Option<String>>(2).map_err(err)? {
                    replaced.insert(id, to);
                    continue;
                }
                place_index.insert(id.clone(), places.len());
                places.push(Place {
                    name: r.get::<_, Option<String>>(1).map_err(err)?.unwrap_or_else(|| id.clone()),
                    id,
                    names: Vec::new(),
                    identifications: Vec::new(),
                    tags: strings(&json(r.get(3).map_err(err)?)),
                    properties: props(&json(r.get(4).map_err(err)?)),
                    sources: cites(&json(r.get(5).map_err(err)?)),
                    mentions: 0,
                });
            }
            let mut q = db.prepare("SELECT place, name, strongs, original, spellings, from_year, to_year, approximate, note FROM place_name ORDER BY place, ord").map_err(err)?;
            let mut rows = q.query([]).map_err(err)?;
            while let Some(r) = rows.next().map_err(err)? {
                let Some(&pi) = place_index.get(&r.get::<_, String>(0).map_err(err)?) else { continue };
                places[pi].names.push(Name {
                    name: r.get(1).map_err(err)?,
                    strongs: r.get::<_, Option<String>>(2).map_err(err)?.unwrap_or_default().split_whitespace().map(String::from).collect(),
                    original: r.get(3).map_err(err)?,
                    spellings: r.get(4).map_err(err)?,
                    dates: dates(r.get(5).map_err(err)?, r.get(6).map_err(err)?, r.get(7).map_err(err)?),
                    note: r.get(8).map_err(err)?,
                });
            }
            let mut q = db
                .prepare("SELECT place, feature, confidence, relation, radius_m, from_year, to_year, approximate, passages, sources FROM identification ORDER BY place, ord")
                .map_err(err)?;
            let mut rows = q.query([]).map_err(err)?;
            while let Some(r) = rows.next().map_err(err)? {
                let Some(&pi) = place_index.get(&r.get::<_, String>(0).map_err(err)?) else { continue };
                let Some(&fi) = feature_index.get(&r.get::<_, String>(1).map_err(err)?) else { continue };
                places[pi].identifications.push(Identification {
                    feature: fi,
                    confidence: Confidence::parse(&r.get::<_, String>(2).map_err(err)?),
                    relation: r.get(3).map_err(err)?,
                    radius_m: r.get(4).map_err(err)?,
                    dates: dates(r.get(5).map_err(err)?, r.get(6).map_err(err)?, r.get(7).map_err(err)?),
                    passages: passages(&json(r.get(8).map_err(err)?)),
                    sources: cites(&json(r.get(9).map_err(err)?)),
                });
            }
            let mut q = db.prepare("SELECT place, COUNT(DISTINCT book || chapter || '.' || verse) FROM mention GROUP BY place").map_err(err)?;
            let mut rows = q.query([]).map_err(err)?;
            while let Some(r) = rows.next().map_err(err)? {
                if let Some(&pi) = place_index.get(&r.get::<_, String>(0).map_err(err)?) {
                    places[pi].mentions = r.get::<_, i64>(1).map_err(err)? as usize;
                }
            }
        }

        // routes
        let mut routes = Vec::new();
        {
            let mut q = db.prepare("SELECT id, name, tags, passages, from_year, to_year, approximate, properties FROM route ORDER BY id").map_err(err)?;
            let mut rows = q.query([]).map_err(err)?;
            while let Some(r) = rows.next().map_err(err)? {
                routes.push(Route {
                    id: r.get(0).map_err(err)?,
                    name: r.get(1).map_err(err)?,
                    tags: strings(&json(r.get(2).map_err(err)?)),
                    passages: passages(&json(r.get(3).map_err(err)?)),
                    dates: dates(r.get(4).map_err(err)?, r.get(5).map_err(err)?, r.get(6).map_err(err)?),
                    properties: props(&json(r.get(7).map_err(err)?)),
                    alternatives: Vec::new(),
                });
            }
            for route in &mut routes {
                let mut q = db.prepare("SELECT id, name, confidence, sources, geometry FROM route_alternative WHERE route = ? ORDER BY ord").map_err(err)?;
                let alts = q
                    .query_map([&route.id], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?))
                    })
                    .map_err(err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(err)?;
                for (id, name, conf, srcs, geometry) in alts {
                    let mut q = db.prepare("SELECT place, verse FROM route_stop WHERE route = ? AND alternative = ? ORDER BY ord").map_err(err)?;
                    let stops = q
                        .query_map(params![route.id, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))
                        .map_err(err)?
                        .filter_map(Result::ok)
                        .filter_map(|(p, verse)| place_index.get(&p).map(|&place| Stop { place, verse }))
                        .collect();
                    route.alternatives.push(Alternative {
                        name: name.unwrap_or_else(|| id.clone()),
                        id,
                        confidence: conf.as_deref().map(Confidence::parse),
                        sources: cites(&json(srcs)),
                        path: Geom::from_geojson(&json(geometry)),
                        stops,
                    });
                }
            }
        }

        Ok(Atlas { db, version, places, features, routes, sources, tags, place_index, feature_index, replaced })
    }

    /// A place by id, following `replaced_by`.
    pub fn place_index(&self, id: &str) -> Option<usize> {
        let mut id = id;
        for _ in 0..8 {
            if let Some(&i) = self.place_index.get(id) {
                return Some(i);
            }
            id = self.replaced.get(id)?;
        }
        None
    }

    pub fn feature_index(&self, id: &str) -> Option<usize> {
        self.feature_index.get(id).copied()
    }

    /// The places named in a chapter (by OSIS book name), in verse order.
    pub fn mentions_in(&self, book: Book, chapter: u16) -> Vec<Mention> {
        let Ok(mut q) = self
            .db
            .prepare_cached("SELECT verse, place, strongs, occurrence, word, confidence, note FROM mention WHERE book = ? AND chapter = ? ORDER BY verse")
        else {
            return Vec::new();
        };
        let rows = q.query_map(params![book.osis(), chapter], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get(2)?, r.get::<_, Option<i64>>(3)?, r.get(4)?, r.get::<_, Option<String>>(5)?, r.get(6)?))
        });
        let Ok(rows) = rows else { return Vec::new() };
        rows.filter_map(Result::ok)
            .filter_map(|(verse, place, strongs, occurrence, word, confidence, note)| {
                Some(Mention {
                    verse: verse as u16,
                    place: self.place_index(&place)?,
                    strongs,
                    occurrence: occurrence.map(|o| o as u32),
                    word,
                    confidence: confidence.as_deref().map(Confidence::parse),
                    note,
                })
            })
            .collect()
    }

    /// Every verse that names a place, in order, with the word.
    pub fn mentions_of(&self, place: usize) -> Vec<(Ref, Option<String>, Option<Confidence>)> {
        let Some(p) = self.places.get(place) else { return Vec::new() };
        let Ok(mut q) = self.db.prepare_cached("SELECT book, chapter, verse, word, confidence FROM mention WHERE place = ?") else { return Vec::new() };
        let Ok(rows) = q.query_map([&p.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get(3)?, r.get::<_, Option<String>>(4)?)))
        else {
            return Vec::new();
        };
        let mut out: Vec<_> = rows
            .filter_map(Result::ok)
            .filter_map(|(b, c, v, w, conf)| Some((Ref { book: Book::from_osis(&b)?, chapter: c as u16, verse: v as u16 }, w, conf.as_deref().map(Confidence::parse))))
            .collect();
        out.sort_by_key(|m| m.0);
        out.dedup_by_key(|m| m.0);
        out
    }

    /// The context article for an entry (`place`, `feature`, `route`), as markdown.
    pub fn context(&self, kind: &str, id: &str) -> Option<String> {
        self.db.query_row("SELECT markdown FROM context WHERE kind = ? AND id = ?", [kind, id], |r| r.get(0)).optional().ok().flatten()
    }

    /// Places whose names start with (or else contain) the words, the most named first.
    pub fn search(&self, words: &str, limit: usize) -> Vec<usize> {
        let w = words.trim().to_lowercase();
        if w.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<(u8, usize)> = self
            .places
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let names = std::iter::once(&p.name).chain(p.names.iter().map(|n| &n.name));
                let mut best = None;
                for n in names {
                    let n = n.to_lowercase();
                    let rank = if n == w { 0 } else if n.starts_with(&w) { 1 } else if n.contains(&w) { 2 } else { continue };
                    best = Some(best.map_or(rank, |b: u8| b.min(rank)));
                }
                best.map(|b| (b, i))
            })
            .collect();
        hits.sort_by_key(|&(rank, i)| (rank, std::cmp::Reverse(self.places[i].mentions)));
        hits.into_iter().take(limit).map(|(_, i)| i).collect()
    }
}

/// Map tiles in an MBTiles file.
pub struct Basemap {
    db: Connection,
    pub min_zoom: u8,
    pub max_zoom: u8,
    /// (west, south, east, north)
    pub bounds: (f64, f64, f64, f64),
    pub attribution: String,
}

impl Basemap {
    pub fn open(path: &Path) -> Res<Basemap> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(err)?;
        let meta = |k: &str| -> Option<String> { db.query_row("SELECT value FROM metadata WHERE name = ?", [k], |r| r.get(0)).optional().ok().flatten() };
        let num = |k: &str, d: u8| meta(k).and_then(|v| v.parse().ok()).unwrap_or(d);
        let b: Vec<f64> = meta("bounds").unwrap_or_default().split(',').filter_map(|v| v.trim().parse().ok()).collect();
        let bounds = if b.len() == 4 { (b[0], b[1], b[2], b[3]) } else { (-180.0, -85.0, 180.0, 85.0) };
        Ok(Basemap { min_zoom: num("minzoom", 0), max_zoom: num("maxzoom", 14), bounds, attribution: meta("attribution").unwrap_or_default(), db })
    }

    /// A tile's image (PNG), by its XYZ address (y from the top, as web maps count).
    pub fn tile(&self, z: u8, x: u32, y: u32) -> Option<Vec<u8>> {
        let row = (1u32 << z) - 1 - y;
        let mut q = self.db.prepare_cached("SELECT tile_data FROM tiles WHERE zoom_level = ? AND tile_column = ? AND tile_row = ?").ok()?;
        q.query_row(params![z, x, row], |r| r.get(0)).optional().ok().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passages_cross_chapters() {
        let p = Passage::parse("Num.22.1-Neh.7.36").unwrap();
        let r = |b: &str, c, v| Ref { book: Book::from_osis(b).unwrap(), chapter: c, verse: v };
        assert!(p.contains(r("Josh", 6, 1)));
        assert!(!p.contains(r("Luke", 19, 1)));
        assert!(Passage::parse("Luke.19.1").unwrap().contains(r("Luke", 19, 1)));
    }

    #[test]
    fn approximate_dates_reach_further() {
        let d = Dates { from: Some(-37), to: Some(-4), approximate: true };
        assert!(d.covers(10) && !d.covers(30));
        assert!(!Dates { approximate: false, ..d }.covers(10));
    }

    #[test]
    fn scoped_identifications() {
        let ident = |feature, passages: &[&str]| Identification {
            feature,
            confidence: Confidence::Certain,
            relation: None,
            radius_m: None,
            dates: Dates::default(),
            passages: passages.iter().filter_map(|p| Passage::parse(p)).collect(),
            sources: Vec::new(),
        };
        let p = Place {
            id: "jericho".into(),
            name: "Jericho".into(),
            names: vec![],
            identifications: vec![ident(0, &[]), ident(1, &["Luke.19.1"])],
            tags: vec![],
            properties: vec![],
            sources: vec![],
            mentions: 0,
        };
        let r = |b: &str, c, v| Ref { book: Book::from_osis(b).unwrap(), chapter: c, verse: v };
        assert_eq!(p.located_in(r("Luke", 19, 1))[0].feature, 1);
        assert_eq!(p.located_in(r("Heb", 11, 30))[0].feature, 0);
    }

    /// With ZOE_TEST_ATLAS pointing at a built atlas.sqlite: the real data reads, and its test cases hold.
    #[test]
    fn reads_a_built_atlas() {
        let Some(path) = std::env::var_os("ZOE_TEST_ATLAS") else { return };
        let a = Atlas::open(Path::new(&path)).unwrap();
        let bethel = &a.places[a.place_index("bethel").unwrap()];
        assert!(bethel.names.iter().any(|n| n.name == "Luz"));
        assert_eq!(a.place_index("beth-el"), a.place_index("bethel"), "replaced_by is followed");
        let hos = a.mentions_in(Book::from_osis("Hos").unwrap(), 1);
        assert!(hos.iter().any(|m| m.verse == 4 && m.occurrence == Some(2)));
    }
}
