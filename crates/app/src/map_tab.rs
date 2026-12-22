//! The map tab: the places of an installed Zoe Atlas on its basemap, for trying the atlas's data and how a reader would
//! use it. It follows the chapter the Bible tab is on (the places it names, where each is thought to be, and how sure),
//! and shows borders (as the text describes them, or as held), regions, rivers and roads, and routes with their
//! alternatives. A period slider picks which dated shapes and identifications show. Clicking a place, a border or a
//! route shows what the atlas says of it, with its sources, in the panel; a verse there opens in the Bible.

use crate::shared::{Shared, TabId};
use atlas::{Atlas, Basemap, Basis, Confidence, Geom, Mention};
use iced::widget::canvas::{self, Canvas, Event, Frame, LineDash, Path, Stroke};
use iced::widget::{button, checkbox, column, container, row, rule, scrollable, slider, space, text, text_input};
use iced::{Color, Element, Length, Point, Rectangle, Size, Vector, mouse};
use scripture::{Book, Ref, RefRange};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::rc::Rc;

/// What can be picked on the map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sel {
    Place(usize),
    Route(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// Every place with a site, as a dot.
    Places,
    /// Areas tagged `region`.
    Regions,
    /// Borders drawn from the text.
    Described,
    /// Borders of the land held.
    Held,
    /// Rivers, wadis, roads.
    Lines,
    Routes,
}

#[derive(Clone, Copy, Debug)]
pub struct Layers {
    pub places: bool,
    pub regions: bool,
    pub described: bool,
    pub held: bool,
    pub lines: bool,
    pub routes: bool,
}

impl Layers {
    fn get(&self, l: Layer) -> bool {
        match l {
            Layer::Places => self.places,
            Layer::Regions => self.regions,
            Layer::Described => self.described,
            Layer::Held => self.held,
            Layer::Lines => self.lines,
            Layer::Routes => self.routes,
        }
    }

    fn set(&mut self, l: Layer, on: bool) {
        match l {
            Layer::Places => self.places = on,
            Layer::Regions => self.regions = on,
            Layer::Described => self.described = on,
            Layer::Held => self.held = on,
            Layer::Lines => self.lines = on,
            Layer::Routes => self.routes = on,
        }
    }
}

/// What makes a place stand out on the map, in mark and label size, opacity and saturation, and in which places are kept
/// when they crowd: how often the Bible names it, or how sure its site is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Emphasis {
    #[default]
    Commonality,
    Confidence,
}

#[derive(Debug, Clone)]
pub enum MapMsg {
    /// The map was dragged this far, in screen pixels.
    Pan(Vector),
    /// Zoom in (or out, negative) by steps, about this point of a canvas of this size.
    Zoom(f32, Point, Size),
    Click(Point, Size),
    Hover(Option<Point>, Size),
    Search(String),
    /// Select and bring into view.
    Pick(Sel),
    /// Show another of the places picked together (those of one site) in the panel.
    Tab(usize),
    /// Select another site of a place (from the panel's list of where it may be).
    Site(usize, usize),
    Clear,
    OpenVerse(RefRange),
    Follow(bool),
    UsePeriod(bool),
    Year(i32),
    Layer(Layer, bool),
    Emphasis(Emphasis),
}

/// What the tab asks of the app.
pub enum Request {
    OpenVerse(RefRange),
}

/// An opened atlas, its basemap, and what is worked out once from them.
pub struct Loaded {
    pub atlas: Atlas,
    pub basemap: Option<Basemap>,
    /// For each feature, the places identified with it.
    places_of: Vec<Vec<usize>>,
    /// Each place's weight by how often it is named, and each confidence's (by [`rank`]): see [`ranked`].
    by_mentions: Vec<f32>,
    by_confidence: [f32; 4],
}

/// Weights from 0 to 1 that spread the same however a measure falls: each value by where its places stand among all of
/// them (the middle of its run once sorted), stretched so the lowest value weighs 0 and the highest 1. Without it, one
/// measure would look heavier than another only for how its values bunch: most places are named in a verse or two,
/// while a third have a certain site.
fn ranked(values: &[u32]) -> HashMap<u32, f32> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let mut mid = Vec::new();
    let mut i = 0;
    while i < sorted.len() {
        let j = sorted[i..].iter().position(|&v| v != sorted[i]).map_or(sorted.len(), |n| i + n);
        mid.push((sorted[i], (i + j) as f32 / 2.0));
        i = j;
    }
    let (lo, hi) = (mid.first().map_or(0.0, |m| m.1), mid.last().map_or(0.0, |m| m.1));
    mid.into_iter().map(|(v, m)| (v, if hi > lo { (m - lo) / (hi - lo) } else { 1.0 })).collect()
}

pub struct MapTab {
    pub id: TabId,
    data: Option<Rc<Loaded>>,
    error: Option<String>,
    /// (longitude, latitude) at the middle of the map.
    pub center: (f64, f64),
    pub zoom: f64,
    size: Size,
    pub year: Option<i32>,
    last_year: i32,
    pub layers: Layers,
    pub emphasis: Emphasis,
    pub follow: bool,
    pub chapter: Option<(Book, u16)>,
    mentions: Vec<Mention>,
    pub selected: Option<Sel>,
    /// The places picked together: those whose site was clicked (Bethel and Luz at Beitin), the most named first. The
    /// panel shows them as tabs.
    group: Vec<usize>,
    hover: Option<Sel>,
    /// The spot on the map that is selected: the site the tabs are the places of. Only it is highlighted.
    site: Option<usize>,
    /// The site under the cursor, outlined.
    hover_site: Option<usize>,
    search: String,
    results: Vec<usize>,
    tiles: RefCell<HashMap<(u8, u32, u32), Option<iced::widget::image::Handle>>>,
    /// The places last drawn as dots: only those whose names had room, so only they can be clicked.
    shown_dots: RefCell<Vec<usize>>,
    /// The dots of each layout zoom worked out so far, for what they were worked out by.
    layouts: RefCell<Layouts>,
}

/// What the dots' layout depends on, beside the zoom.
#[derive(Clone, Copy, PartialEq)]
struct LayoutKey {
    emphasis: Emphasis,
    year: Option<i32>,
    /// The regions and border layers (whose places' marks show with their areas).
    regions: (bool, bool, bool),
    /// The view's size, roughly (how large an area may be and still show).
    view: (u32, u32),
}

/// The dots at one layout zoom, the weightiest first: each place, the name it goes by, and which side of its mark the
/// name takes (in [`spots`]).
type Layout = Vec<(usize, usize, usize)>;

/// The layouts worked out, by level (twice the zoom), and what for.
type Layouts = (Option<LayoutKey>, HashMap<i32, Rc<Layout>>);

const MIN_ZOOM: f64 = 3.0;
const MAX_ZOOM: f64 = 14.0;
const WATER: Color = Color::from_rgb(0.106, 0.133, 0.169);
const INK: Color = Color::from_rgb(0.93, 0.91, 0.86);
const GOLD: Color = Color::from_rgb(0.98, 0.78, 0.36);

fn world(lon: f64, lat: f64, zoom: f64) -> (f64, f64) {
    let s = 256.0 * 2f64.powf(zoom);
    let lat = lat.clamp(-85.0, 85.0).to_radians();
    ((lon + 180.0) / 360.0 * s, (1.0 - lat.tan().asinh() / PI) / 2.0 * s)
}

fn unworld(x: f64, y: f64, zoom: f64) -> (f64, f64) {
    let s = 256.0 * 2f64.powf(zoom);
    (x / s * 360.0 - 180.0, (PI * (1.0 - 2.0 * y / s)).sinh().atan().to_degrees())
}

fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

/// A color more see-through by `a`, keeping what transparency it had.
fn fainter(c: Color, a: f32) -> Color {
    Color { a: c.a * a, ..c }
}

/// A color of its own for each feature, from its id.
fn hue(id: &str) -> Color {
    const P: [Color; 8] = [
        Color::from_rgb(0.95, 0.55, 0.45),
        Color::from_rgb(0.55, 0.75, 0.95),
        Color::from_rgb(0.65, 0.85, 0.55),
        Color::from_rgb(0.85, 0.65, 0.95),
        Color::from_rgb(0.95, 0.80, 0.45),
        Color::from_rgb(0.45, 0.85, 0.80),
        Color::from_rgb(0.95, 0.60, 0.75),
        Color::from_rgb(0.75, 0.75, 0.55),
    ];
    let h = id.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    P[h as usize % P.len()]
}

fn is_water(tags: &[String]) -> bool {
    tags.iter().any(|t| matches!(t.as_str(), "river" | "wadi" | "body-of-water" | "spring" | "mouth-of-river" | "canal"))
}

fn rank(c: Confidence) -> u8 {
    match c {
        Confidence::Certain => 0,
        Confidence::Probable => 1,
        Confidence::Possible => 2,
        Confidence::Doubtful => 3,
    }
}

fn year_words(y: i32) -> String {
    if y < 0 { format!("{} BC", -y) } else { format!("AD {y}") }
}

fn verse_label(r: Ref) -> String {
    format!("{} {}:{}", r.book.name(), r.chapter, r.verse)
}

impl MapTab {
    pub fn new(id: TabId, sh: &Shared) -> MapTab {
        let (data, error) = match sh.backend.atlas_files() {
            None => (None, Some("No atlas is installed. Add the ZoeAtlas module (and ZoeBasemap for the map) to a modules folder.".to_string())),
            Some((atlas, basemap)) => match Atlas::open(&atlas) {
                Err(e) => (None, Some(format!("The atlas could not be read: {e}"))),
                Ok(atlas) => {
                    let mut places_of = vec![Vec::new(); atlas.features.len()];
                    for (pi, p) in atlas.places.iter().enumerate() {
                        for i in &p.identifications {
                            if !places_of[i.feature].contains(&pi) {
                                places_of[i.feature].push(pi);
                            }
                        }
                    }
                    let basemap = basemap.and_then(|b| Basemap::open(&b).ok());
                    // Weighed among the places that are on the map.
                    let mapped: Vec<&atlas::Place> = atlas.places.iter().filter(|p| !p.identifications.is_empty()).collect();
                    let mentions = ranked(&mapped.iter().map(|p| p.mentions as u32).collect::<Vec<_>>());
                    let by_mentions = atlas.places.iter().map(|p| mentions.get(&(p.mentions as u32)).copied().unwrap_or(0.0)).collect();
                    // Surer first is lower in rank, so turned about to weigh more.
                    let sure = ranked(&mapped.iter().filter_map(|p| p.identifications.iter().map(|i| 3 - rank(i.confidence) as u32).max()).collect::<Vec<_>>());
                    let by_confidence = std::array::from_fn(|r| {
                        // A confidence no place has at best (a doubtful second site, say) sits between its neighbours'.
                        let at = |r: usize| sure.get(&(3 - r as u32)).copied();
                        at(r).unwrap_or_else(|| (r as f32 / 3.0 - 1.0).abs())
                    });
                    (Some(Rc::new(Loaded { atlas, basemap, places_of, by_mentions, by_confidence })), None)
                }
            },
        };
        MapTab {
            id,
            data,
            error,
            center: (35.3, 31.8),
            zoom: 7.0,
            size: Size::new(800.0, 600.0),
            year: None,
            last_year: -1000,
            layers: Layers { places: true, regions: false, described: true, held: true, lines: true, routes: true },
            emphasis: Emphasis::default(),
            follow: true,
            chapter: None,
            mentions: Vec::new(),
            selected: None,
            group: Vec::new(),
            hover: None,
            site: None,
            hover_site: None,
            search: String::new(),
            results: Vec::new(),
            tiles: RefCell::new(HashMap::new()),
            shown_dots: RefCell::new(Vec::new()),
            layouts: RefCell::new((None, HashMap::new())),
        }
    }

    pub fn title(&self) -> String {
        match (&self.data, self.selected) {
            (Some(d), Some(Sel::Place(p))) => format!("Map \u{b7} {}", d.atlas.places[p].name),
            (Some(_), _) if self.follow => match self.chapter {
                Some((b, c)) => format!("Map \u{b7} {} {c}", b.name()),
                None => "Map".into(),
            },
            _ => "Map".into(),
        }
    }

    /// The Bible tab moved to a chapter: when following it, show the places it names.
    pub fn follow_chapter(&mut self, book: Book, chapter: u16) {
        if !self.follow || self.chapter == Some((book, chapter)) {
            return;
        }
        self.chapter = Some((book, chapter));
        let Some(data) = self.data.clone() else { return };
        self.mentions = data.atlas.mentions_in(book, chapter);
        if matches!(self.selected, Some(Sel::Place(_))) {
            self.selected = None;
            self.site = None;
            self.group.clear();
        }
        // Bring the chapter's places into view.
        let pts: Vec<(f64, f64)> = self.chapter_places(&data).iter().filter_map(|(_, ids, _)| ids.first().map(|&(f, _)| f)).filter_map(|f| data.atlas.features[f].anchor()).collect();
        self.fit(&pts, 9.0);
    }

    // ---- geometry ---------------------------------------------------------------

    fn to_screen(&self, lon: f64, lat: f64) -> Point {
        let (cx, cy) = world(self.center.0, self.center.1, self.zoom);
        let (x, y) = world(lon, lat, self.zoom);
        Point::new((x - cx + self.size.width as f64 / 2.0) as f32, (y - cy + self.size.height as f64 / 2.0) as f32)
    }

    fn to_geo(&self, p: Point) -> (f64, f64) {
        let (cx, cy) = world(self.center.0, self.center.1, self.zoom);
        unworld(cx + p.x as f64 - self.size.width as f64 / 2.0, cy + p.y as f64 - self.size.height as f64 / 2.0, self.zoom)
    }

    /// Center on these points and zoom so all show, no closer than `max_zoom`.
    fn fit(&mut self, pts: &[(f64, f64)], max_zoom: f64) {
        if pts.is_empty() {
            return;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for &(lon, lat) in pts {
            let (x, y) = world(lon, lat, 0.0);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let (w, h) = ((self.size.width as f64 - 120.0).max(100.0), (self.size.height as f64 - 120.0).max(100.0));
        let zx = if x1 > x0 { (w / (x1 - x0)).log2() } else { max_zoom };
        let zy = if y1 > y0 { (h / (y1 - y0)).log2() } else { max_zoom };
        self.zoom = zx.min(zy).min(max_zoom).clamp(MIN_ZOOM, MAX_ZOOM);
        self.center = unworld((x0 + x1) / 2.0, (y0 + y1) / 2.0, 0.0);
    }

    /// Whether an area is worth drawing at this zoom: not a speck (zoomed far out), and not so large that the map is
    /// well inside it, its edges far off the screen (zoomed far in). The chapter's areas and the selection's show
    /// whatever their size.
    fn fits_view(&self, f: &atlas::Feature) -> bool {
        self.area_fits(f, self.zoom)
    }

    /// As [`MapTab::fits_view`], at zoom `z`.
    fn area_fits(&self, f: &atlas::Feature, z: f64) -> bool {
        // Across, in pixels: smaller and the area is a speck; larger (its narrower side, against the view's wider) and
        // the view is lost inside it.
        const SPECK: f32 = 60.0;
        const ENGULFS: f32 = 1.2;
        let Some((w, h)) = f
            .shapes
            .iter()
            .filter(|s| matches!(s.geom, Geom::Areas(_)))
            .map(|s| {
                let (x0, y0, x1, y1) = s.bbox;
                let (a, b) = (world(x0, y1, z), world(x1, y0, z));
                ((b.0 - a.0).abs() as f32, (b.1 - a.1).abs() as f32)
            })
            .reduce(|(w, h), (sw, sh)| (w.max(sw), h.max(sh)))
        else {
            return true;
        };
        w.max(h) >= SPECK && w.min(h) <= ENGULFS * self.size.width.max(self.size.height)
    }

    /// Whether a river, road or wall is long enough on the screen to be worth drawing: zoomed far out, a short one is a
    /// scratch among the marks. A long one stays however far in the map zooms, as the line one is following.
    fn long_enough(&self, f: &atlas::Feature) -> bool {
        f.shapes.iter().filter(|s| matches!(s.geom, Geom::Lines(_))).any(|s| {
            let (x0, y0, x1, y1) = s.bbox;
            let (a, b) = (self.to_screen(x0, y1), self.to_screen(x1, y0));
            (b.x - a.x).abs().max((b.y - a.y).abs()) >= SCRATCH
        })
    }

    fn meters_per_px(&self, lat: f64) -> f64 {
        156_543.03 * lat.to_radians().cos() / 2f64.powf(self.zoom)
    }

    // ---- what shows -------------------------------------------------------------

    /// The places the chapter names, the first verse of each, with where each is (feature, confidence), the best first,
    /// and whether it is uncertain which place the verse means.
    fn chapter_places(&self, data: &Loaded) -> Vec<(usize, Vec<(usize, Confidence)>, (u16, Option<Confidence>))> {
        let Some((book, chapter)) = self.chapter else { return Vec::new() };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for m in &self.mentions {
            if !seen.insert(m.place) {
                continue;
            }
            let p = &data.atlas.places[m.place];
            let verse = Ref { book, chapter, verse: m.verse };
            let mut ids: Vec<(usize, Confidence)> = p
                .located_in(verse)
                .into_iter()
                .filter(|i| self.year.is_none_or(|y| !i.dates.is_set() || i.dates.covers(y)))
                .map(|i| (i.feature, i.confidence))
                .collect();
            ids.sort_by_key(|&(_, c)| rank(c));
            ids.dedup_by_key(|&mut (f, _)| f);
            out.push((m.place, ids, (m.verse, m.confidence)));
        }
        out
    }

    /// Where to put a place's dot: its best site for the year.
    fn place_point(&self, data: &Loaded, place: usize) -> Option<(f64, f64)> {
        data.atlas.features[self.best_site(data, place)?.0].anchor()
    }

    /// A place's most likely site for the year, and how sure it is.
    fn best_site(&self, data: &Loaded, place: usize) -> Option<(usize, Confidence)> {
        let p = &data.atlas.places[place];
        let best = p.located_at(self.year).into_iter().min_by_key(|i| rank(i.confidence))?;
        Some((best.feature, best.confidence))
    }

    /// How much a place at a site stands out, from 0 to 1, by the emphasis chosen: how often the Bible names the place,
    /// or how sure the site is; each ranked among all places, so both spread alike (see [`ranked`]).
    fn weight(&self, data: &Loaded, place: usize, conf: Confidence) -> f32 {
        match self.emphasis {
            Emphasis::Commonality => data.by_mentions[place],
            Emphasis::Confidence => data.by_confidence[rank(conf) as usize],
        }
    }

    /// A place's weight at its likeliest site.
    fn place_weight(&self, data: &Loaded, place: usize) -> f32 {
        let conf = self.best_site(data, place).map_or(Confidence::Possible, |(_, c)| c);
        self.weight(data, place, conf)
    }

    /// Whether the layers show a feature's area: a border by the border layers, a region by the regions layer.
    fn area_layer_on(&self, f: &atlas::Feature) -> bool {
        if f.shapes.iter().any(|s| s.basis.is_some()) {
            self.layers.described || self.layers.held
        } else {
            self.layers.regions && f.tags.iter().any(|t| t == "region")
        }
    }

    /// The features whose lines and areas show: by layer, and those of the chapter and the selection.
    fn shown_features(&self, data: &Loaded) -> Vec<usize> {
        let a = &data.atlas;
        let mut out: Vec<usize> = Vec::new();
        let add = |f: usize, out: &mut Vec<usize>| {
            if !out.contains(&f) {
                out.push(f);
            }
        };
        for (fi, f) in a.features.iter().enumerate() {
            let bordered = f.shapes.iter().any(|s| s.basis.is_some());
            let area = f.shapes.iter().any(|s| matches!(s.geom, Geom::Areas(_)));
            let line = f.shapes.iter().any(|s| matches!(s.geom, Geom::Lines(_)));
            if (area && self.area_layer_on(f)) || (bordered && !area && (self.layers.described || self.layers.held)) || (line && self.layers.lines)
            {
                if (area && !line && !self.fits_view(f)) || (line && !area && !self.long_enough(f)) {
                    continue;
                }
                add(fi, &mut out);
            }
        }
        for (_, ids, _) in self.chapter_places(data) {
            for (f, _) in ids {
                add(f, &mut out);
            }
        }
        if let Some(f) = self.site {
            add(f, &mut out);
        }
        for f in self.kindred_areas(data) {
            add(f, &mut out);
        }
        out
    }

    /// The other areas the selected place may be (Uz: Edom, the Negeb), softly lit beside the one selected.
    fn kindred_areas(&self, data: &Loaded) -> Vec<usize> {
        let Some(Sel::Place(p)) = self.selected else { return Vec::new() };
        let a = &data.atlas;
        a.places[p]
            .located_at(self.year)
            .into_iter()
            .map(|i| i.feature)
            .filter(|&f| Some(f) != self.site && a.features[f].shapes.iter().any(|s| matches!(s.geom, Geom::Areas(_))))
            .collect()
    }

    fn shown_routes(&self, data: &Loaded) -> Vec<usize> {
        let chapter = self.chapter.map(|(b, c)| (Ref { book: b, chapter: c, verse: 1 }, Ref { book: b, chapter: c, verse: 200 }));
        data.atlas
            .routes
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                // By layer only while long enough on the screen to follow (as rivers and roads); the selected route
                // and the chapter's whatever their size.
                (self.layers.routes && self.route_long_enough(data, *i))
                    || self.selected == Some(Sel::Route(*i))
                    || chapter.is_some_and(|(s, e)| r.passages.iter().any(|p| p.start <= e && s <= p.end))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Whether any of a route's ways spans enough of the screen to follow (see [`MapTab::long_enough`]).
    fn route_long_enough(&self, data: &Loaded, route: usize) -> bool {
        (0..data.atlas.routes[route].alternatives.len()).any(|alt| {
            let pts: Vec<Point> = self.route_points(data, route, alt).into_iter().map(|(_, (x, y))| self.to_screen(x, y)).collect();
            let span = |f: fn(&Point) -> f32| pts.iter().map(f).fold(f32::MIN, f32::max) - pts.iter().map(f).fold(f32::MAX, f32::min);
            pts.len() > 1 && span(|p| p.x).max(span(|p| p.y)) >= SCRATCH
        })
    }

    /// The stops of a route's alternative, as points: each stop's best site for the route's years.
    fn route_points(&self, data: &Loaded, route: usize, alt: usize) -> Vec<(usize, (f64, f64))> {
        let r = &data.atlas.routes[route];
        let year = self.year.or(r.dates.from);
        r.alternatives[alt]
            .stops
            .iter()
            .filter_map(|s| {
                let p = &data.atlas.places[s.place];
                let best = p.located_at(year).into_iter().min_by_key(|i| rank(i.confidence))?;
                Some((s.place, data.atlas.features[best.feature].anchor()?))
            })
            .collect()
    }

    /// What is under a point of the map: a place's dot first, then a route, a line, an area.
    /// What is under a point of the map: a place's dot first, then a route, a line, an area; with the site that was hit,
    /// when it was a place's.
    fn hit(&self, p: Point) -> Option<(Sel, Option<usize>)> {
        let data = self.data.clone()?;
        let near = |q: Point, r: f32| (q.x - p.x).hypot(q.y - p.y) <= r;
        let mut best: Option<(f32, Sel, Option<usize>)> = None;
        let offer = |q: Point, sel: Sel, site: Option<usize>, best: &mut Option<(f32, Sel, Option<usize>)>| {
            let d = (q.x - p.x).hypot(q.y - p.y);
            if d <= 10.0 && best.is_none_or(|(b, _, _)| d < b) {
                *best = Some((d, sel, site));
            }
        };
        for (place, ids, _) in self.chapter_places(&data) {
            for (f, _) in ids {
                if let Some((lon, lat)) = data.atlas.features[f].anchor() {
                    offer(self.to_screen(lon, lat), Sel::Place(place), Some(f), &mut best);
                }
            }
        }
        if let (Some(Sel::Place(pl)), Some(f)) = (self.selected, self.site)
            && let Some((lon, lat)) = data.atlas.features[f].anchor()
        {
            offer(self.to_screen(lon, lat), Sel::Place(pl), Some(f), &mut best);
        }
        for r in self.shown_routes(&data) {
            for a in 0..data.atlas.routes[r].alternatives.len() {
                for (place, (lon, lat)) in self.route_points(&data, r, a) {
                    offer(self.to_screen(lon, lat), Sel::Place(place), self.best_site(&data, place).map(|(f, _)| f), &mut best);
                }
            }
        }
        for &pl in self.shown_dots.borrow().iter() {
            if let Some((x, y)) = self.place_point(&data, pl) {
                offer(self.to_screen(x, y), Sel::Place(pl), self.best_site(&data, pl).map(|(f, _)| f), &mut best);
            }
        }
        if let Some((_, sel, site)) = best {
            return Some((sel, site));
        }
        // A route's line.
        let seg = |a: Point, b: Point| {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
            near(Point::new(a.x + t * dx, a.y + t * dy), 5.0)
        };
        for r in self.shown_routes(&data) {
            for a in 0..data.atlas.routes[r].alternatives.len() {
                let pts: Vec<Point> = self.route_points(&data, r, a).iter().map(|(_, (x, y))| self.to_screen(*x, *y)).collect();
                if pts.windows(2).any(|w| seg(w[0], w[1])) {
                    return Some((Sel::Route(r), None));
                }
            }
        }
        let features = self.shown_features(&data);
        for &f in &features {
            for s in data.atlas.features[f].shapes_at(self.year) {
                if let Geom::Lines(ls) = &s.geom {
                    for l in ls {
                        let pts: Vec<Point> = l.iter().map(|&(x, y)| self.to_screen(x, y)).collect();
                        if pts.windows(2).any(|w| seg(w[0], w[1]))
                            && let Some(&pl) = self.places_at(&data, f).first()
                        {
                            return Some((Sel::Place(pl), Some(f)));
                        }
                    }
                }
            }
        }
        let (lon, lat) = self.to_geo(p);
        let mut areas: Vec<(f64, usize)> = Vec::new();
        for &f in &features {
            for s in data.atlas.features[f].shapes_at(self.year) {
                if !self.basis_shown(s.basis) {
                    continue;
                }
                if s.geom.contains(lon, lat) && !data.places_of[f].is_empty() {
                    let (a, b, c, d) = s.bbox;
                    areas.push(((c - a) * (d - b), f));
                }
            }
        }
        areas.sort_by(|a, b| a.0.total_cmp(&b.0));
        let &(_, f) = areas.first()?;
        Some((Sel::Place(*self.places_at(&data, f).first()?), Some(f)))
    }

    /// The places a site is the site of: those the chapter names first, then the most named.
    fn places_at(&self, data: &Loaded, feature: usize) -> Vec<usize> {
        let mut places = data.places_of[feature].clone();
        places.sort_by_key(|&p| (!self.mentions.iter().any(|m| m.place == p), std::cmp::Reverse(data.atlas.places[p].mentions)));
        places
    }

    /// Select a place, with the others of the same site as tabs beside it.
    fn select_place(&mut self, place: usize, site: Option<usize>) {
        let Some(data) = self.data.clone() else { return };
        let site = site.or_else(|| self.best_site(&data, place).map(|(f, _)| f));
        self.group = site.map(|f| self.places_at(&data, f)).unwrap_or_default();
        if !self.group.contains(&place) {
            self.group.insert(0, place);
        }
        self.selected = Some(Sel::Place(place));
        self.site = site;
    }

    /// How much larger the map is drawn than it is laid out. Which places show and where their names go are worked out at
    /// zoom levels half a step apart, and only scaled between them: worked out afresh at every zoom, they would shift
    /// and flicker as the map zooms. Laid out a little smaller than drawn, nothing laid out clear can overlap.
    fn layout_scale(&self) -> f32 {
        2f64.powf(self.zoom - (self.zoom * 2.0).floor() / 2.0) as f32
    }

    /// A point on the screen, where it is in the layout (see [`MapTab::layout_scale`]).
    fn to_layout(&self, p: Point, size: Size) -> Point {
        let (cx, cy, s) = (size.width / 2.0, size.height / 2.0, self.layout_scale());
        Point::new(cx + (p.x - cx) / s, cy + (p.y - cy) / s)
    }

    /// The name a region goes by on the map: of the places identified with an area, however unlikely, the one the Bible
    /// names most. None for a site that is not an area.
    fn region_name(&self, data: &Loaded, site: usize) -> Option<usize> {
        let a = &data.atlas;
        if !a.features[site].shapes.iter().any(|s| matches!(s.geom, Geom::Areas(_))) {
            return None;
        }
        data.places_of[site].iter().copied().max_by_key(|&p| a.places[p].mentions)
    }

    /// The places drawn as dots at this zoom, each with its name beside it: the weightiest first, each where neither its
    /// mark nor its name would crowd a weightier one's. Worked out over the whole map, not the screen, at zoom levels half
    /// a step apart (see [`MapTab::layout_scale`]), each from the one below: so a place shown stays shown as the map
    /// zooms in, and nothing comes and goes as it pans.
    fn layout(&self, data: &Loaded) -> Rc<Layout> {
        let key = LayoutKey {
            emphasis: self.emphasis,
            year: self.year,
            regions: (self.layers.regions, self.layers.described, self.layers.held),
            view: ((self.size.width / 100.0) as u32, (self.size.height / 100.0) as u32),
        };
        let level = (self.zoom * 2.0).floor() as i32;
        let mut cache = self.layouts.borrow_mut();
        if cache.0 != Some(key) {
            *cache = (Some(key), HashMap::new());
        }
        if let Some(l) = cache.1.get(&level) {
            return l.clone();
        }
        let a = &data.atlas;
        // Each place that has a site: where, its weight, its mark's radius, its name, and the name's size.
        struct Cand {
            place: usize,
            by: usize,
            at: (f64, f64),
            r: f32,
            size: f32,
            name_len: usize,
            /// For a region's mark, the area it marks: shown only while the area is.
            area: Option<usize>,
        }
        let mut cands: Vec<(f32, usize, Cand)> = Vec::new();
        for pl in 0..a.places.len() {
            let Some((fi, c)) = self.best_site(data, pl) else { continue };
            let Some(at) = a.features[fi].anchor() else { continue };
            let w = self.weight(data, pl, c);
            let by = self.region_name(data, fi).unwrap_or(pl);
            let size = label_size(self.place_weight(data, by), 0.0);
            // A region's mark stands for its area, so it goes where the area goes: off with the area's layer (or, for a
            // region known only by a point, the regions layer), and too small or too large as the area is.
            let ft = &a.features[fi];
            let has_area = ft.shapes.iter().any(|s| matches!(s.geom, Geom::Areas(_)));
            let mut area = None;
            if place_glyph(a, pl, fi) == Glyph::Region {
                if has_area {
                    if !self.area_layer_on(ft) {
                        continue;
                    }
                    area = Some(fi);
                } else if !self.layers.regions {
                    continue;
                }
            }
            cands.push((w, a.places[pl].mentions, Cand { place: pl, by, at, r: mark_radius(w), size, name_len: a.places[by].name.chars().count(), area }));
        }
        cands.sort_by(|x, y| y.0.total_cmp(&x.0).then(y.1.cmp(&x.1)));
        let index_of: HashMap<usize, usize> = cands.iter().enumerate().map(|(i, c)| (c.2.place, i)).collect();

        // From the lowest level not yet worked out up to this one, each starting from the one below.
        let low = (MIN_ZOOM * 2.0) as i32;
        let mut from = level;
        while from > low && !cache.1.contains_key(&(from - 1)) {
            from -= 1;
        }
        let mut last: Rc<Layout> = cache.1.get(&(from - 1)).cloned().unwrap_or_default();
        for lv in from..=level {
            let z = lv as f64 / 2.0;
            let mut boxes = Boxes::default();
            let mut out: Layout = Vec::new();
            let mut seen = HashSet::new();
            let mut kept = HashSet::new();
            // Try to place one; true if it fit.
            let try_place = |c: &Cand, sides: &mut dyn Iterator<Item = usize>, boxes: &mut Boxes, out: &mut Layout| -> bool {
                if c.area.is_some_and(|f| !self.area_fits(&a.features[f], z)) {
                    return false;
                }
                let (x, y) = world(c.at.0, c.at.1, z);
                let p = Point::new(x as f32, y as f32);
                let mark = square(p, c.r);
                // Clear of the other marks by a gap, and of their names.
                let clear = square(p, c.r + DOT_GAP);
                if boxes.marks_hit(&clear) || boxes.hit(&mark) {
                    return false;
                }
                for side in sides {
                    let (off, align) = spots(c.r, c.size)[side];
                    let room = text_box_len(c.name_len, p + off, c.size, align);
                    if !boxes.hit(&room) && !boxes.marks_hit(&room) {
                        boxes.add_mark(mark);
                        boxes.add(room);
                        out.push((c.place, c.by, side));
                        return true;
                    }
                }
                false
            };
            // Those shown a level out stay, on the same side if it still has room.
            for &(pl, by, side) in last.iter() {
                let Some(&i) = index_of.get(&pl) else { continue };
                let c = &cands[i].2;
                if try_place(c, &mut std::iter::once(side).chain((0..4).filter(move |&s| s != side)), &mut boxes, &mut out) {
                    seen.insert(by);
                    kept.insert(pl);
                }
            }
            for (_, _, c) in &cands {
                if kept.contains(&c.place) || seen.contains(&c.by) {
                    continue;
                }
                if try_place(c, &mut (0..4), &mut boxes, &mut out) {
                    seen.insert(c.by);
                }
            }
            // The weightiest first, as drawn.
            out.sort_by_key(|&(pl, _, _)| index_of[&pl]);
            let l = Rc::new(out);
            cache.1.insert(lv, l.clone());
            last = l;
        }
        last
    }

    fn basis_shown(&self, basis: Option<Basis>) -> bool {
        match basis {
            Some(Basis::Described) => self.layers.described,
            Some(Basis::Held) => self.layers.held,
            None => true,
        }
    }

    // ---- update -----------------------------------------------------------------

    pub fn update(&mut self, msg: MapMsg) -> Option<Request> {
        match msg {
            MapMsg::Pan(d) => {
                let (cx, cy) = world(self.center.0, self.center.1, self.zoom);
                self.center = unworld(cx - d.x as f64, cy - d.y as f64, self.zoom);
            }
            MapMsg::Zoom(steps, at, size) => {
                self.size = size;
                let before = self.to_geo(at);
                self.zoom = (self.zoom + steps as f64).clamp(MIN_ZOOM, MAX_ZOOM);
                // Keep the point under the cursor where it was.
                let after = self.to_screen(before.0, before.1);
                let (cx, cy) = world(self.center.0, self.center.1, self.zoom);
                self.center = unworld(cx + (after.x - at.x) as f64, cy + (after.y - at.y) as f64, self.zoom);
            }
            MapMsg::Click(at, size) => {
                self.size = size;
                match self.hit(at) {
                    Some((Sel::Place(p), site)) => self.select_place(p, site),
                    other => {
                        self.group.clear();
                        self.site = None;
                        self.selected = other.map(|(sel, _)| sel);
                    }
                }
            }
            MapMsg::Hover(at, size) => {
                self.size = size;
                let hit = at.and_then(|p| self.hit(p));
                self.hover = hit.map(|(sel, _)| sel);
                self.hover_site = hit.and_then(|(_, site)| site);
            }
            MapMsg::Tab(p) => self.selected = Some(Sel::Place(p)),
            MapMsg::Site(p, f) => {
                // Another of the place's sites, from the panel: it becomes the selection, its places the tabs.
                self.select_place(p, Some(f));
                if let Some(d) = self.data.clone()
                    && let Some(pt) = d.atlas.features[f].anchor()
                {
                    self.center = pt;
                    self.zoom = self.zoom.max(8.0);
                }
            }
            MapMsg::Search(s) => {
                self.results = self.data.as_ref().map(|d| d.atlas.search(&s, 12)).unwrap_or_default();
                self.search = s;
            }
            MapMsg::Pick(sel) => {
                match sel {
                    Sel::Place(p) => self.select_place(p, None),
                    Sel::Route(_) => {
                        self.group.clear();
                        self.site = None;
                        self.selected = Some(sel);
                    }
                }
                self.search.clear();
                self.results.clear();
                self.bring_into_view(sel);
            }
            MapMsg::Clear => {
                self.selected = None;
                self.site = None;
                self.group.clear();
            }
            MapMsg::OpenVerse(r) => return Some(Request::OpenVerse(r)),
            MapMsg::Follow(on) => {
                self.follow = on;
                if !on {
                    self.chapter = None;
                    self.mentions.clear();
                }
            }
            MapMsg::UsePeriod(on) => self.year = on.then_some(self.last_year),
            MapMsg::Year(y) => {
                self.last_year = y;
                self.year = Some(y);
            }
            MapMsg::Layer(l, on) => self.layers.set(l, on),
            MapMsg::Emphasis(e) => self.emphasis = e,
        }
        None
    }

    fn bring_into_view(&mut self, sel: Sel) {
        let Some(data) = self.data.clone() else { return };
        let a = &data.atlas;
        let pts: Vec<(f64, f64)> = match sel {
            Sel::Place(_) => self.site.and_then(|f| a.features[f].anchor()).into_iter().collect(),
            Sel::Route(r) => (0..a.routes[r].alternatives.len()).flat_map(|alt| self.route_points(&data, r, alt)).map(|(_, p)| p).collect(),
        };
        self.fit(&pts, 10.0);
    }

    // ---- view -------------------------------------------------------------------

    pub fn view<'a>(&'a self, _sh: &'a Shared) -> Element<'a, MapMsg> {
        let Some(data) = self.data.as_deref() else {
            return container(text(self.error.clone().unwrap_or_default()).size(14)).padding(24).center(Length::Fill).into();
        };
        // Two canvases, the overlays above the tiles: in one, the renderer draws a frame's images after its shapes, so the
        // tiles would cover the borders and dots. A stack puts each child after the first in a layer of its own.
        let tiles = Canvas::new(MapView { tab: self, data, tiles: true }).width(Length::Fill).height(Length::Fill);
        let marks = Canvas::new(MapView { tab: self, data, tiles: false }).width(Length::Fill).height(Length::Fill);
        let map = iced::widget::stack![tiles, marks].width(Length::Fill).height(Length::Fill);
        let panel = container(scrollable(self.panel(data).padding(14)).height(Length::Fill)).width(360).height(Length::Fill);
        row![map, rule::vertical(1), panel].height(Length::Fill).into()
    }

    fn panel<'a>(&'a self, data: &'a Loaded) -> iced::widget::Column<'a, MapMsg> {
        let a = &data.atlas;
        let mut col = column![].spacing(10);
        col = col.push(text_input("Find a place\u{2026}", &self.search).on_input(MapMsg::Search).padding([5, 8]).size(14));
        if !self.results.is_empty() {
            let mut list = column![].spacing(2);
            for &p in &self.results {
                let pl = &a.places[p];
                let alt: Vec<&str> = pl.names.iter().map(|n| n.name.as_str()).filter(|n| *n != pl.name).take(3).collect();
                let label = if alt.is_empty() { format!("{}  ({} verses)", pl.name, pl.mentions) } else { format!("{} \u{b7} {}  ({} verses)", pl.name, alt.join(", "), pl.mentions) };
                list = list.push(link(label, MapMsg::Pick(Sel::Place(p))));
            }
            col = col.push(list);
        }

        // Controls.
        let follow_label = match self.chapter {
            Some((b, c)) if self.follow => format!("Follow the Bible \u{b7} {} {c}", b.name()),
            _ => "Follow the Bible".into(),
        };
        col = col.push(checkbox(self.follow).label(follow_label).on_toggle(MapMsg::Follow).size(15).text_size(13));
        let period = match self.year {
            Some(y) => format!("Period \u{b7} {}", year_words(y)),
            None => "Period \u{b7} all".into(),
        };
        col = col.push(checkbox(self.year.is_some()).label(period).on_toggle(MapMsg::UsePeriod).size(15).text_size(13));
        if self.year.is_some() {
            col = col.push(slider(-2100..=100, self.last_year, MapMsg::Year).step(10));
        }
        let emphasis = |label: &'static str, e: Emphasis| -> Element<'a, MapMsg> {
            let on = self.emphasis == e;
            button(text(label).size(12))
                .padding([3, 10])
                .style(move |theme: &iced::Theme, status| if on { button::primary(theme, status) } else { button::secondary(theme, status) })
                .on_press(MapMsg::Emphasis(e))
                .into()
        };
        col = col.push(
            row![text("Emphasize").size(13), emphasis("How often named", Emphasis::Commonality), emphasis("How sure", Emphasis::Confidence)]
                .spacing(6)
                .align_y(iced::Alignment::Center),
        );
        let layer = |label: &'static str, l: Layer| -> Element<'a, MapMsg> {
            checkbox(self.layers.get(l)).label(label).on_toggle(move |on| MapMsg::Layer(l, on)).size(14).text_size(12).width(Length::FillPortion(1)).into()
        };
        col = col.push(
            column![
                row![layer("All places", Layer::Places), layer("Regions", Layer::Regions)],
                row![layer("Borders, described", Layer::Described), layer("Borders, held", Layer::Held)],
                row![layer("Rivers & roads", Layer::Lines), layer("Routes", Layer::Routes)],
            ]
            .spacing(4),
        );
        col = col.push(rule::horizontal(1));

        col = match self.selected {
            Some(Sel::Place(p)) => {
                if self.group.len() > 1 {
                    col = col.push(self.place_tabs(data, p));
                }
                col.push(self.place_panel(data, p))
            }
            Some(Sel::Route(r)) => col.push(self.route_panel(data, r)),
            None => col.push(self.chapter_panel(data)),
        };
        col
    }

    fn chapter_panel<'a>(&'a self, data: &'a Loaded) -> Element<'a, MapMsg> {
        let a = &data.atlas;
        let Some((book, chapter)) = self.chapter else {
            return text("Pick a place on the map or search for one. With \u{201c}Follow the Bible\u{201d} on, the places of the chapter you read show here.")
                .size(13)
                .style(text::secondary)
                .into();
        };
        let places = self.chapter_places(data);
        let mut col = column![heading(format!("{} {chapter}", book.name())), text(format!("{} places named", places.len())).size(12).style(text::secondary)].spacing(6);
        for (p, ids, (verse, unsure)) in places {
            let pl = &a.places[p];
            let site = match ids.first() {
                Some(&(f, c)) => format!("{} ({})", a.features[f].name, c.word()),
                None => "no site".into(),
            };
            let more = if ids.len() > 1 { format!(" +{} other sites", ids.len() - 1) } else { String::new() };
            let unsure = unsure.map(|c| format!(" \u{b7} which place: {}", c.word())).unwrap_or_default();
            col = col.push(
                row![
                    link(format!("{verse}"), MapMsg::OpenVerse(RefRange::verse(Ref { book, chapter, verse }))),
                    column![link(pl.name.clone(), MapMsg::Pick(Sel::Place(p))), text(format!("{site}{more}{unsure}")).size(11).style(text::secondary)],
                ]
                .spacing(8),
            );
        }
        for r in self.shown_routes(data) {
            col = col.push(link(format!("Route: {}", a.routes[r].name), MapMsg::Pick(Sel::Route(r))));
        }
        col.into()
    }

    fn place_panel<'a>(&'a self, data: &'a Loaded, p: usize) -> Element<'a, MapMsg> {
        let a = &data.atlas;
        let pl = &a.places[p];
        let mut col = column![row![heading(pl.name.clone()), space::horizontal(), link("\u{2715}".into(), MapMsg::Clear)]].spacing(6);
        if !pl.tags.is_empty() {
            col = col.push(small(pl.tags.join(" \u{b7} ")));
        }
        for n in &pl.names {
            let mut s = n.name.clone();
            if !n.strongs.is_empty() {
                s.push_str(&format!("  {}", n.strongs.join(" ")));
            }
            if let Some(o) = &n.original {
                s.push_str(&format!("  {o}"));
            }
            if n.dates.is_set() {
                s.push_str(&format!("  ({})", n.dates.words()));
            }
            col = col.push(text(s).size(13));
            if let Some(note) = &n.note {
                col = col.push(small(note.clone()));
            }
        }

        col = col.push(subheading("Where"));
        let mut ids: Vec<_> = pl.identifications.iter().collect();
        ids.sort_by_key(|i| (i.passages.len().min(1), rank(i.confidence)));
        if ids.is_empty() {
            col = col.push(small("No site is proposed.".into()));
        }
        for i in ids {
            let f = &a.features[i.feature];
            let mut how = i.confidence.word().to_string();
            if let Some(r) = &i.relation {
                how.push_str(&format!(" \u{b7} {r}"));
            }
            if let Some(m) = i.radius_m {
                how.push_str(&format!(" (within {:.0} km)", m / 1000.0));
            }
            if i.dates.is_set() {
                how.push_str(&format!(" \u{b7} {}", i.dates.words()));
            }
            let here = self.site == Some(i.feature);
            let name: Element<'a, MapMsg> = if here {
                text(format!("{} \u{2190} selected", f.name)).size(13).font(iced::Font { weight: iced::font::Weight::Bold, ..iced::Font::DEFAULT }).into()
            } else {
                link(f.name.clone(), MapMsg::Site(p, i.feature))
            };
            let mut block = column![row![dot(i.confidence), name].spacing(6).align_y(iced::Center), small(how)].spacing(2);
            if !i.passages.is_empty() {
                block = block.push(small(format!("only in {}", i.passages.iter().map(|p| p.label()).collect::<Vec<_>>().join("; "))));
            }
            col = col.push(container(block).padding(iced::Padding { top: 0.0, right: 0.0, bottom: 4.0, left: 4.0 }));
        }

        let verses = a.mentions_of(p);
        col = col.push(subheading(format!("Named in {} verses", verses.len())));
        let mut list = column![].spacing(1);
        for (r, word, unsure) in verses.iter().take(120) {
            let mut label = verse_label(*r);
            if let Some(w) = word {
                label.push_str(&format!(" \u{b7} {w}"));
            }
            if let Some(c) = unsure {
                label.push_str(&format!(" (which place: {})", c.word()));
            }
            list = list.push(link(label, MapMsg::OpenVerse(RefRange::verse(*r))));
        }
        if verses.len() > 120 {
            list = list.push(small(format!("and {} more", verses.len() - 120)));
        }
        col = col.push(list);
        if let Some(md) = a.context("place", &pl.id) {
            col = col.push(subheading("Context"));
            col = col.push(text(md).size(13));
        }
        col.into()
    }

    /// The places picked together, as tabs: the one shown lit.
    fn place_tabs<'a>(&'a self, data: &'a Loaded, shown: usize) -> Element<'a, MapMsg> {
        let tabs = self.group.iter().map(|&p| {
            let on = p == shown;
            button(text(data.atlas.places[p].name.clone()).size(12))
                .padding([3, 9])
                .style(move |theme: &iced::Theme, status| if on { button::primary(theme, status) } else { button::secondary(theme, status) })
                .on_press(MapMsg::Tab(p))
                .into()
        });
        iced::widget::row(tabs).spacing(4).wrap().into()
    }

    fn route_panel<'a>(&'a self, data: &'a Loaded, r: usize) -> Element<'a, MapMsg> {
        let a = &data.atlas;
        let rt = &a.routes[r];
        let mut col = column![row![heading(rt.name.clone()), space::horizontal(), link("\u{2715}".into(), MapMsg::Clear)]].spacing(6);
        let mut about = rt.tags.join(" \u{b7} ");
        if rt.dates.is_set() {
            about.push_str(&format!(" \u{b7} {}", rt.dates.words()));
        }
        col = col.push(small(about));
        for p in &rt.passages {
            col = col.push(link(p.label(), MapMsg::OpenVerse(RefRange::verse(p.start))));
        }
        for (ai, alt) in rt.alternatives.iter().enumerate() {
            let conf = alt.confidence.map(|c| format!(" ({})", c.word())).unwrap_or_default();
            col = col.push(row![swatch(route_color(ai)), subheading(format!("{}{conf}", alt.name))].spacing(6).align_y(iced::Center));
            let mut stops = column![].spacing(1);
            for s in &alt.stops {
                let name = a.places[s.place].name.clone();
                let label = match &s.verse {
                    Some(v) => format!("{name} \u{b7} {}", v.replace('.', " ")),
                    None => name,
                };
                stops = stops.push(link(label, MapMsg::Pick(Sel::Place(s.place))));
            }
            col = col.push(stops);
        }
        col.into()
    }

    fn tile(&self, bm: &Basemap, z: u8, x: u32, y: u32) -> Option<iced::widget::image::Handle> {
        let mut tiles = self.tiles.borrow_mut();
        // As pixels a tile is 256 KiB: some 150 MiB at most, a few screens' worth at every level.
        if tiles.len() > 600 {
            tiles.clear();
        }
        tiles.entry((z, x, y)).or_insert_with(|| bm.tile(z, x, y).and_then(|png| decode_tile(&png))).clone()
    }
}

/// A tile as pixels. The renderer decodes an encoded image off the main thread and draws nothing until it is done, so
/// tiles given to it as PNG would blink out each time the map zooms to another level of tiles (and when they come back
/// into view); pixels it takes at once.
fn decode_tile(bytes: &[u8]) -> Option<iced::widget::image::Handle> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let px = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => px.to_vec(),
        png::ColorType::Rgb => px.as_chunks::<3>().0.iter().flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => px.as_chunks::<2>().0.iter().flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
        png::ColorType::Grayscale => px.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        // (Expanded to one of the above.)
        png::ColorType::Indexed => return None,
    };
    Some(iced::widget::image::Handle::from_rgba(info.width, info.height, rgba))
}

fn heading<'a>(s: String) -> Element<'a, MapMsg> {
    text(s).size(19).into()
}

fn subheading<'a>(s: impl Into<String>) -> Element<'a, MapMsg> {
    text(s.into()).size(14).font(iced::Font { weight: iced::font::Weight::Bold, ..iced::Font::DEFAULT }).into()
}

fn small<'a>(s: String) -> Element<'a, MapMsg> {
    text(s).size(12).style(text::secondary).into()
}

fn link<'a>(s: String, msg: MapMsg) -> Element<'a, MapMsg> {
    button(text(s).size(13)).padding([1, 0]).style(button::text).on_press(msg).into()
}

/// A confidence as a weight, from 1 for certain to 0 for doubtful.
fn sureness(conf: Confidence) -> f32 {
    match conf {
        Confidence::Certain => 1.0,
        Confidence::Probable => 0.67,
        Confidence::Possible => 0.33,
        Confidence::Doubtful => 0.0,
    }
}

/// A color as strong as a weight: full at 1, paler and more see-through down to 0.
fn sure(c: Color, w: f32) -> Color {
    let saturation = 0.12 + 0.88 * w;
    let gray = 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
    let mix = |v: f32| gray + (v - gray) * saturation;
    Color { r: mix(c.r), g: mix(c.g), b: mix(c.b), a: c.a * opacity(w) }
}

/// How opaque a mark, and its label, is for its weight.
fn opacity(w: f32) -> f32 {
    0.4 + 0.6 * w
}

/// One step less sure: for a verse that may mean another place.
fn less_sure(c: Confidence) -> Confidence {
    match c {
        Confidence::Certain => Confidence::Probable,
        Confidence::Probable => Confidence::Possible,
        _ => Confidence::Doubtful,
    }
}

/// Gold as sure as a confidence: for the panel's dots, which always show confidence.
fn confidence_color(c: Confidence) -> Color {
    sure(GOLD, sureness(c))
}

/// The radius of a place's mark, by its weight: from 1.4 px to about 7.
fn mark_radius(w: f32) -> f32 {
    1.4 + 6.0 * w
}

/// The size of a place's name, by its weight: from about 10 px to 16; `base` is added for labels that stand out (the
/// chapter's, the selection's).
fn label_size(w: f32, base: f32) -> f32 {
    base + 9.5 + 6.35 * w
}

/// Where a name goes beside its mark: anchored this far from the mark, lying so from there, taking this room (in the
/// layout).
struct Spot {
    off: Vector,
    align: iced::widget::text::Alignment,
    room: Rectangle,
}

/// How far across the screen (in pixels, its extent) a river, road or route must reach to be drawn by its layer.
const SCRATCH: f32 = 80.0;

/// How far apart marks are kept, beyond their edges.
const DOT_GAP: f32 = 8.0;

/// Where a name may go beside a mark of radius `r`, in order of preference: above, right, below, left. Each is where the
/// words are anchored, from the mark, and how they lie from there.
fn spots(r: f32, size: f32) -> [(Vector, iced::widget::text::Alignment); 4] {
    use iced::widget::text::Alignment as A;
    let gap = r + 2.0;
    let rise = size * 0.6;
    [(Vector::new(0.0, -gap - rise), A::Center), (Vector::new(gap, 0.0), A::Left), (Vector::new(0.0, gap + rise), A::Center), (Vector::new(-gap, 0.0), A::Right)]
}

/// Boxes laid out so far, names and marks apart, binned by where they are so a new one is checked only against those
/// near it.
#[derive(Default)]
struct Boxes {
    names: HashMap<(i32, i32), Vec<Rectangle>>,
    marks: HashMap<(i32, i32), Vec<Rectangle>>,
}

impl Boxes {
    const CELL: f32 = 64.0;

    fn cells(r: &Rectangle) -> impl Iterator<Item = (i32, i32)> {
        let (x0, x1) = ((r.x / Self::CELL).floor() as i32, ((r.x + r.width) / Self::CELL).floor() as i32);
        let (y0, y1) = ((r.y / Self::CELL).floor() as i32, ((r.y + r.height) / Self::CELL).floor() as i32);
        (x0..=x1).flat_map(move |x| (y0..=y1).map(move |y| (x, y)))
    }

    fn any(bins: &HashMap<(i32, i32), Vec<Rectangle>>, r: &Rectangle) -> bool {
        Self::cells(r).any(|c| bins.get(&c).is_some_and(|v| v.iter().any(|b| b.intersects(r))))
    }

    /// Whether `r` crowds a name.
    fn hit(&self, r: &Rectangle) -> bool {
        Self::any(&self.names, r)
    }

    /// Whether `r` crowds a mark.
    fn marks_hit(&self, r: &Rectangle) -> bool {
        Self::any(&self.marks, r)
    }

    fn add(&mut self, r: Rectangle) {
        for c in Self::cells(&r) {
            self.names.entry(c).or_default().push(r);
        }
    }

    fn add_mark(&mut self, r: Rectangle) {
        for c in Self::cells(&r) {
            self.marks.entry(c).or_default().push(r);
        }
    }
}

/// The room words take, anchored at `at`: as wide as a guess from their length.
fn text_box(s: &str, at: Point, size: f32, align: iced::widget::text::Alignment) -> Rectangle {
    text_box_len(s.chars().count(), at, size, align)
}

/// The room `len` characters take, anchored at `at`.
fn text_box_len(len: usize, at: Point, size: f32, align: iced::widget::text::Alignment) -> Rectangle {
    use iced::widget::text::Alignment as A;
    let w = len as f32 * size * 0.55;
    let x = match align {
        A::Left => at.x,
        A::Right => at.x - w,
        _ => at.x - w / 2.0,
    };
    Rectangle::new(Point::new(x, at.y - size * 0.6), Size::new(w, size * 1.2))
}

/// The square a mark of radius `r` at `p` covers.
fn square(p: Point, r: f32) -> Rectangle {
    Rectangle::new(Point::new(p.x - r, p.y - r), Size::new(2.0 * r, 2.0 * r))
}

/// What kind of place a mark stands for, by its site's tags (OpenBible.info's types).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Glyph {
    /// A town or village: a dot.
    Town,
    /// A settlement named often (50 verses or more): a hexagon (a ring would read as the selection's).
    City,
    /// A mountain, hill, ridge, cliff: a triangle.
    Height,
    /// A river, spring, well, pool, sea: a diamond, blue.
    Water,
    /// An altar, wall, gate, building, fortress: a square.
    Structure,
    /// A region, a people's land, a plain: a hollow square.
    Region,
    /// A valley or pass: a V.
    Valley,
    /// A tree, garden, forest, field: a cross.
    Growth,
    /// An island: a ring.
    Island,
}

/// The mark for a place at one of its sites: a region's (or a place "around" a site: the land about a town) is the
/// region's, whatever the site is; else the site's kind.
fn place_glyph(a: &Atlas, place: usize, feature: usize) -> Glyph {
    let p = &a.places[place];
    let around = p.identifications.iter().any(|i| i.feature == feature && i.relation.as_deref() == Some("around"));
    if around || p.tags.iter().any(|t| t == "region" || t == "people-group") {
        return Glyph::Region;
    }
    glyph_of(&a.features[feature].tags, p.mentions)
}

fn glyph_of(tags: &[String], mentions: usize) -> Glyph {
    let has = |names: &[&str]| tags.iter().any(|t| names.contains(&t.as_str()));
    if has(&["settlement", "district-in-settlement", "campsite"]) {
        if mentions >= 50 { Glyph::City } else { Glyph::Town }
    } else if has(&["mountain", "hill", "mountain-range", "mountain-ridge", "cliff", "promontory", "plateau", "rock"]) {
        Glyph::Height
    } else if has(&["river", "wadi", "spring", "well", "pool", "body-of-water", "mouth-of-river", "canal", "harbor", "marsh"]) {
        Glyph::Water
    } else if has(&["altar", "structure", "wall", "gate", "fortification", "hall", "room", "stone-heap", "mine", "cave"]) {
        Glyph::Structure
    } else if has(&["valley", "mountain-pass"]) {
        Glyph::Valley
    } else if has(&["tree", "garden", "forest", "field"]) {
        Glyph::Growth
    } else if has(&["island", "archipelago"]) {
        Glyph::Island
    } else if has(&["region", "people-group", "natural-area", "probability-center-radial", "probability-center-n-s"]) {
        Glyph::Region
    } else {
        Glyph::Town
    }
}

/// The color a kind of place is drawn in when it is not picked out.
fn glyph_color(g: Glyph) -> Color {
    match g {
        Glyph::Water => Color::from_rgb(0.55, 0.78, 0.98),
        Glyph::Height => Color::from_rgb(0.9, 0.76, 0.58),
        Glyph::Growth => Color::from_rgb(0.62, 0.86, 0.55),
        Glyph::Region => Color::from_rgb(0.85, 0.75, 0.95),
        _ => Color::from_rgb(0.95, 0.93, 0.87),
    }
}

/// Draw a mark of radius `r` at `p`, with a dark edge so it reads on any ground.
fn draw_glyph(f: &mut Frame, g: Glyph, p: Point, r: f32, color: Color) {
    let edge = Color::from_rgba(0.04, 0.05, 0.07, 0.85 * color.a);
    let thin = Stroke::default().with_color(edge).with_width(1.0);
    let poly = |pts: &[(f32, f32)]| {
        Path::new(|b| {
            for (i, &(x, y)) in pts.iter().enumerate() {
                let q = Point::new(p.x + x * r, p.y + y * r);
                if i == 0 { b.move_to(q) } else { b.line_to(q) }
            }
            b.close();
        })
    };
    match g {
        Glyph::Town => {
            let c = Path::circle(p, r);
            f.fill(&c, color);
            f.stroke(&c, thin);
        }
        Glyph::City => {
            let k = 1.1;
            let hex: Vec<(f32, f32)> = (0..6)
                .map(|i| {
                    let t = std::f32::consts::FRAC_PI_3 * i as f32 + std::f32::consts::FRAC_PI_6;
                    (k * t.cos(), k * t.sin())
                })
                .collect();
            let h = poly(&hex);
            f.fill(&h, color);
            f.stroke(&h, Stroke::default().with_color(edge).with_width(1.4));
        }
        Glyph::Height => {
            let t = poly(&[(0.0, -1.25), (1.15, 0.85), (-1.15, 0.85)]);
            f.fill(&t, color);
            f.stroke(&t, thin);
        }
        Glyph::Water => {
            let d = poly(&[(0.0, -1.2), (1.0, 0.0), (0.0, 1.2), (-1.0, 0.0)]);
            f.fill(&d, color);
            f.stroke(&d, thin);
        }
        Glyph::Structure => {
            let s = poly(&[(-0.85, -0.85), (0.85, -0.85), (0.85, 0.85), (-0.85, 0.85)]);
            f.fill(&s, color);
            f.stroke(&s, thin);
        }
        Glyph::Region => {
            let s = poly(&[(-0.9, -0.9), (0.9, -0.9), (0.9, 0.9), (-0.9, 0.9)]);
            f.stroke(&s, Stroke::default().with_color(edge).with_width(3.0));
            f.stroke(&s, Stroke::default().with_color(color).with_width(1.5));
        }
        Glyph::Valley => {
            let v = Path::new(|b| {
                b.move_to(Point::new(p.x - r, p.y - r * 0.8));
                b.line_to(Point::new(p.x, p.y + r * 0.9));
                b.line_to(Point::new(p.x + r, p.y - r * 0.8));
            });
            f.stroke(&v, Stroke::default().with_color(edge).with_width(3.5));
            f.stroke(&v, Stroke::default().with_color(color).with_width(1.8));
        }
        Glyph::Growth => {
            let w = 0.38;
            let plus = poly(&[(-w, -1.1), (w, -1.1), (w, -w), (1.1, -w), (1.1, w), (w, w), (w, 1.1), (-w, 1.1), (-w, w), (-1.1, w), (-1.1, -w), (-w, -w)]);
            f.fill(&plus, color);
            f.stroke(&plus, thin);
        }
        Glyph::Island => {
            let c = Path::circle(p, r);
            f.stroke(&c, Stroke::default().with_color(edge).with_width(3.5));
            f.stroke(&c, Stroke::default().with_color(color).with_width(1.8));
        }
    }
}

fn route_color(alt: usize) -> Color {
    [Color::from_rgb(1.0, 0.55, 0.3), Color::from_rgb(0.5, 0.8, 1.0), Color::from_rgb(0.75, 0.6, 1.0)][alt % 3]
}

fn dot<'a>(c: Confidence) -> Element<'a, MapMsg> {
    swatch(confidence_color(c))
}

fn swatch<'a>(c: Color) -> Element<'a, MapMsg> {
    container(space::horizontal().width(10).height(10))
        .style(move |_| container::Style { background: Some(c.into()), border: iced::Border { radius: 5.0.into(), ..Default::default() }, ..Default::default() })
        .into()
}

// ---- the canvas ---------------------------------------------------------------------------------------------------

struct MapView<'a> {
    tab: &'a MapTab,
    data: &'a Loaded,
    /// The basemap's tiles, or (above them) the atlas's marks, which also take the mouse.
    tiles: bool,
}

#[derive(Default)]
struct Drag {
    at: Option<Point>,
    moved: bool,
}

impl canvas::Program<MapMsg> for MapView<'_> {
    type State = Drag;

    fn update(&self, state: &mut Drag, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<canvas::Action<MapMsg>> {
        if self.tiles {
            return None;
        }
        let size = bounds.size();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let p = cursor.position_in(bounds)?;
                state.at = Some(p);
                state.moved = false;
                Some(canvas::Action::capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(from) = state.at {
                    let p = cursor.position_from(bounds.position())?;
                    let d = p - from;
                    if d.x.abs() + d.y.abs() > 0.0 {
                        state.moved = true;
                        state.at = Some(p);
                        return Some(canvas::Action::publish(MapMsg::Pan(d)).and_capture());
                    }
                    None
                } else {
                    Some(canvas::Action::publish(MapMsg::Hover(cursor.position_in(bounds), size)))
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let was = state.at.take()?;
                if state.moved {
                    return Some(canvas::Action::capture());
                }
                Some(canvas::Action::publish(MapMsg::Click(was, size)).and_capture())
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let p = cursor.position_in(bounds)?;
                let steps = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => y * 0.5,
                    mouse::ScrollDelta::Pixels { y, .. } => y / 120.0,
                };
                Some(canvas::Action::publish(MapMsg::Zoom(steps, p, size)).and_capture())
            }
            _ => None,
        }
    }

    fn mouse_interaction(&self, state: &Drag, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if self.tiles {
            mouse::Interaction::default()
        } else if state.at.is_some() && state.moved {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) && self.tab.hover.is_some() {
            mouse::Interaction::Pointer
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(&self, _state: &Drag, renderer: &iced::Renderer, _theme: &iced::Theme, bounds: Rectangle, _cursor: mouse::Cursor) -> Vec<canvas::Geometry> {
        // The tab's size is what the last message said; drawing uses the real one.
        let mut tab = Painter { tab: self.tab, data: self.data, size: bounds.size() };
        let mut f = Frame::new(renderer, bounds.size());
        if self.tiles {
            f.fill_rectangle(Point::ORIGIN, bounds.size(), WATER);
            tab.tiles(&mut f);
        } else {
            tab.overlays(&mut f);
        }
        vec![f.into_geometry()]
    }
}

/// Draws the map at the canvas's size.
struct Painter<'a> {
    tab: &'a MapTab,
    data: &'a Loaded,
    size: Size,
}

impl Painter<'_> {
    /// The name a region goes by on the map: of the places identified with an area, however unlikely, the one the Bible
    /// names most. None for a site that is not an area.
    fn region_name(&self, site: usize) -> Option<usize> {
        self.tab.region_name(self.data, site)
    }

    /// How much an area stands out: as the selected place, when it is one identified with the area; otherwise as the
    /// weightiest place identified with it.
    fn area_weight(&self, site: usize) -> f32 {
        let a = &self.data.atlas;
        let w = |p: usize| {
            let c = a.places[p].identifications.iter().filter(|i| i.feature == site).map(|i| i.confidence).min()?;
            Some(self.tab.weight(self.data, p, c))
        };
        if let Some(Sel::Place(p)) = self.tab.selected
            && let Some(w) = w(p)
        {
            return w;
        }
        self.data.places_of[site].iter().filter_map(|&p| w(p)).fold(0.0, f32::max)
    }

    fn screen(&self, lon: f64, lat: f64) -> Point {
        let t = self.tab;
        let (cx, cy) = world(t.center.0, t.center.1, t.zoom);
        let (x, y) = world(lon, lat, t.zoom);
        Point::new((x - cx + self.size.width as f64 / 2.0) as f32, (y - cy + self.size.height as f64 / 2.0) as f32)
    }

    fn tiles(&mut self, f: &mut Frame) {
        let Some(bm) = &self.data.basemap else { return };
        let t = self.tab;
        let z = (t.zoom.round() as i64).clamp(bm.min_zoom as i64, bm.max_zoom as i64) as u8;
        let scale = 2f64.powf(t.zoom - z as f64);
        let (cx, cy) = world(t.center.0, t.center.1, z as f64);
        let (w, h) = (self.size.width as f64 / scale, self.size.height as f64 / scale);
        let (left, top) = (cx - w / 2.0, cy - h / 2.0);
        let n = 1i64 << z;
        let (x0, x1) = ((left / 256.0).floor() as i64, ((left + w) / 256.0).floor() as i64);
        let (y0, y1) = ((top / 256.0).floor().max(0.0) as i64, (((top + h) / 256.0).floor() as i64).min(n - 1));
        let place = |px: f64, py: f64, side: f64| Rectangle::new(Point::new(((px - left) * scale) as f32, ((py - top) * scale) as f32), Size::new((side * scale) as f32 + 0.6, (side * scale) as f32 + 0.6));
        let mut found = Vec::new();
        let mut parents = HashSet::new();
        for y in y0..=y1 {
            for x in x0..=x1 {
                let xw = x.rem_euclid(n) as u32;
                match t.tile(bm, z, xw, y as u32) {
                    Some(handle) => found.push((place(x as f64 * 256.0, y as f64 * 256.0, 256.0), handle)),
                    None => {
                        // A coarser tile stands in, drawn first and covered by the finer ones that there are.
                        for up in 1..=6u8 {
                            if z < up || z - up < bm.min_zoom {
                                break;
                            }
                            let (px, py) = (xw >> up, (y as u32) >> up);
                            if let Some(handle) = t.tile(bm, z - up, px, py) {
                                let side = 256.0 * (1u64 << up) as f64;
                                let shift = (x - xw as i64) as f64 * 256.0;
                                if parents.insert((z - up, px, py, x - xw as i64)) {
                                    f.draw_image(place(px as f64 * side + shift, py as f64 * side, side), canvas::Image::new(handle));
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
        for (r, handle) in found {
            f.draw_image(r, canvas::Image::new(handle));
        }
    }

    fn path_of(&self, ring: &[(f64, f64)], close: bool) -> Path {
        Path::new(|b| {
            for (i, &(x, y)) in ring.iter().enumerate() {
                let p = self.screen(x, y);
                if i == 0 { b.move_to(p) } else { b.line_to(p) }
            }
            if close {
                b.close();
            }
        })
    }

    /// A place's name beside its mark (at `p`, `r` across to its edge): above it if there is room, clear of the other
    /// names and marks, else to the right, below or to the left; left out if none has room. Room is looked for in the
    /// layout, so a name keeps its side while the map zooms.
    fn label_spot(&self, s: &str, p: Point, r: f32, size: f32, taken: &[Rectangle], marks: &[Rectangle]) -> Option<Spot> {
        self.label_spot_from(s, p, r, size, 0, taken, marks)
    }

    /// As [`Painter::label_spot`], trying side `first` (in [`spots`]) before the rest.
    #[allow(clippy::too_many_arguments)]
    fn label_spot_from(&self, s: &str, p: Point, r: f32, size: f32, first: usize, taken: &[Rectangle], marks: &[Rectangle]) -> Option<Spot> {
        let spots = spots(r, size);
        let q = self.lay(p);
        for (off, align) in std::iter::once(first).chain((0..4).filter(|&i| i != first)).map(|i| spots[i]) {
            let room = text_box(s, q + off, size, align);
            if taken.iter().chain(marks).any(|t| t.intersects(&room)) {
                continue;
            }
            return Some(Spot { off, align, room });
        }
        None
    }

    /// A place's name where [`Painter::label_spot`] found room.
    #[allow(clippy::too_many_arguments)]
    fn place_label_at(&self, f: &mut Frame, s: &str, p: Point, size: f32, color: Color, spot: Spot, taken: &mut Vec<Rectangle>) {
        taken.push(spot.room);
        self.words(f, s, p + spot.off, size, color, spot.align);
    }

    /// A place's name beside its mark, if there is room (see [`Painter::label_spot`]).
    #[allow(clippy::too_many_arguments)]
    fn place_label(&self, f: &mut Frame, s: &str, p: Point, r: f32, size: f32, color: Color, taken: &mut Vec<Rectangle>, marks: &[Rectangle]) -> bool {
        match self.label_spot(s, p, r, size, taken, marks) {
            Some(spot) => {
                self.place_label_at(f, s, p, size, color, spot, taken);
                true
            }
            None => false,
        }
    }

    /// A name centred at `at`, if it crowds no other name or mark.
    #[allow(clippy::too_many_arguments)]
    fn label(&self, f: &mut Frame, s: &str, at: Point, size: f32, color: Color, taken: &mut Vec<Rectangle>, marks: &[Rectangle]) -> bool {
        use iced::widget::text::Alignment as A;
        let room = text_box(s, self.lay(at), size, A::Center);
        if taken.iter().chain(marks).any(|t| t.intersects(&room)) {
            return false;
        }
        taken.push(room);
        self.words(f, s, at, size, color, A::Center);
        true
    }

    /// Where a point on the screen is in the layout.
    fn lay(&self, p: Point) -> Point {
        self.tab.to_layout(p, self.size)
    }

    /// The square a mark covers, in the layout.
    fn mark_box(&self, p: Point, r: f32) -> Rectangle {
        square(self.lay(p), r)
    }

    /// Words with a dark halo, anchored at `at`.
    fn words(&self, f: &mut Frame, s: &str, at: Point, size: f32, color: Color, align: iced::widget::text::Alignment) {
        let text = |dx: f32, dy: f32, c: Color| canvas::Text {
            content: s.to_string(),
            position: Point::new(at.x + dx, at.y + dy),
            color: c,
            size: size.into(),
            align_x: align,
            align_y: iced::alignment::Vertical::Center,
            ..canvas::Text::default()
        };
        // A dark halo, then the words.
        for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
            f.fill_text(text(dx, dy, Color::from_rgba(0.05, 0.06, 0.08, 0.85 * color.a)));
        }
        f.fill_text(text(0.0, 0.0, color));
    }

    fn overlays(&mut self, f: &mut Frame) {
        let t = self.tab;
        let a = &self.data.atlas;
        let mut taken: Vec<Rectangle> = Vec::new();
        let chapter = t.chapter_places(self.data);
        let selected_features: HashSet<usize> = t.site.into_iter().collect();
        let hovered: HashSet<usize> = t.hover_site.into_iter().collect();
        let kindred: HashSet<usize> = t.kindred_areas(self.data).into_iter().collect();
        let features = t.shown_features(self.data);

        // Areas, largest first so the small ones stay on top.
        let mut areas: Vec<(f64, usize, &atlas::Shape)> = Vec::new();
        for &fi in &features {
            for s in a.features[fi].shapes_at(t.year) {
                if matches!(s.geom, Geom::Areas(_)) && t.basis_shown(s.basis) {
                    let (x0, y0, x1, y1) = s.bbox;
                    areas.push(((x1 - x0) * (y1 - y0), fi, s));
                }
            }
        }
        areas.sort_by(|x, y| y.0.total_cmp(&x.0));
        let mut area_labels = Vec::new();
        for &(_, fi, s) in &areas {
            let Geom::Areas(polys) = &s.geom else { continue };
            let ft = &a.features[fi];
            let chosen = selected_features.contains(&fi);
            let soft = kindred.contains(&fi);
            let lit = chosen || hovered.contains(&fi) || soft;
            let w = self.area_weight(fi);
            let c = sure(hue(&ft.id), w);
            let white = with_alpha(Color::WHITE, opacity(w));
            for poly in polys {
                let path = Path::new(|b| {
                    for ring in poly {
                        for (i, &(x, y)) in ring.iter().enumerate() {
                            let p = self.screen(x, y);
                            if i == 0 { b.move_to(p) } else { b.line_to(p) }
                        }
                        b.close();
                    }
                });
                f.fill(&path, fainter(c, if chosen { 0.3 } else if soft { 0.2 } else { 0.12 }));
                // Only a region picked out (selected, its kin, under the cursor) is outlined; the rest are a tint.
                if lit {
                    let dash: &[f32] = if s.basis == Some(Basis::Described) { &[7.0, 4.0] } else { &[] };
                    f.stroke(&path, Stroke { line_dash: LineDash { segments: dash, offset: 0 }, ..Stroke::default().with_color(if chosen { white } else if soft { fainter(white, 0.45) } else { fainter(c, 0.85) }).with_width(if chosen { 2.5 } else { 2.0 }) });
                }
            }
            area_labels.push((fi, s.geom.anchor(), chosen));
        }

        // Lines: rivers blue, roads and walls tan.
        for &fi in &features {
            let ft = &a.features[fi];
            let lit = selected_features.contains(&fi) || hovered.contains(&fi);
            for s in ft.shapes_at(t.year) {
                let Geom::Lines(ls) = &s.geom else { continue };
                let c = if is_water(&ft.tags) { Color::from_rgb(0.45, 0.68, 0.9) } else { Color::from_rgb(0.85, 0.72, 0.5) };
                for l in ls {
                    let path = self.path_of(l, false);
                    f.stroke(&path, Stroke::default().with_color(with_alpha(c, if lit { 1.0 } else { 0.7 })).with_width(if lit { 3.0 } else { 1.5 }));
                }
            }
        }

        // Routes, each alternative its own color; dashed after the first.
        let route_lit = |r: usize| t.selected == Some(Sel::Route(r)) || t.hover == Some(Sel::Route(r));
        let mut stops_drawn = Vec::new();
        for r in t.shown_routes(self.data) {
            for ai in 0..a.routes[r].alternatives.len() {
                let pts = t.route_points(self.data, r, ai);
                let c = route_color(ai);
                let line: Vec<(f64, f64)> = pts.iter().map(|(_, p)| *p).collect();
                let path = self.path_of(&line, false);
                let dash: &[f32] = if ai == 0 { &[] } else { &[8.0, 5.0] };
                f.stroke(&path, Stroke { line_dash: LineDash { segments: dash, offset: 0 }, ..Stroke::default().with_color(with_alpha(c, if route_lit(r) { 1.0 } else { 0.75 })).with_width(if route_lit(r) { 3.5 } else { 2.2 }) });
                for (place, (x, y)) in pts {
                    let p = self.screen(x, y);
                    f.fill(&Path::circle(p, 2.8), c);
                    stops_drawn.push((place, p));
                }
            }
        }

        // Every place, as a faint dot, labelled as there is room: the most named first.
        // Where each mark is drawn, for the names to keep clear of. The dots come last, with their names.
        let mut marks: Vec<Rectangle> = stops_drawn.iter().map(|&(_, p)| self.mark_box(p, 2.8)).collect();

        // The chapter's places: each proposed site, styled by how sure it is; others joined to the best by a thin line.
        let mut chapter_labels = Vec::new();
        for (pl, ids, (verse, unsure)) in &chapter {
            let Some(&(best, best_c)) = ids.first() else { continue };
            let Some(bp) = a.features[best].anchor().map(|(x, y)| self.screen(x, y)) else { continue };
            for &(fi, _) in ids.iter().skip(1) {
                if let Some((x, y)) = a.features[fi].anchor() {
                    let q = self.screen(x, y);
                    f.stroke(&Path::line(bp, q), Stroke { line_dash: LineDash { segments: &[3.0, 3.0], offset: 0 }, ..Stroke::default().with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.35)).with_width(1.0) });
                }
            }
            for (k, &(fi, c)) in ids.iter().enumerate().rev() {
                if let Some((x, y)) = a.features[fi].anchor() {
                    let r = self.site(f, a, *pl, fi, c, self.screen(x, y), k == 0, unsure.is_some(), false);
                    marks.push(self.mark_box(self.screen(x, y), r));
                }
            }
            let mark = if unsure.is_some() { "?" } else { "" };
            let c = if unsure.is_some() { less_sure(best_c) } else { best_c };
            let r = self.site_radius(*pl, c, true);
            chapter_labels.push((mark, *verse, bp, r, *pl, best, c));
        }

        // The selected spot, and only it: the place shown in the panel, at the site picked.
        let mut selected_at = None;
        if let (Some(Sel::Place(pl)), Some(fi)) = (t.selected, t.site)
            && let Some((x, y)) = a.features[fi].anchor()
        {
            let p = self.screen(x, y);
            let c = a.places[pl].identifications.iter().find(|i| i.feature == fi).map_or(Confidence::Possible, |i| i.confidence);
            let is_area = a.features[fi].shapes.iter().any(|s| matches!(s.geom, Geom::Areas(_)));
            let ring = mark_radius(t.weight(self.data, pl, c)) + 5.0;
            if !is_area {
                f.stroke(&Path::circle(p, ring), Stroke::default().with_color(Color::WHITE).with_width(2.0));
            }
            let r = self.site(f, a, pl, fi, c, p, true, false, true);
            let r = if is_area { r } else { ring + 1.0 };
            marks.push(self.mark_box(p, r));
            selected_at = Some((p, fi, r));
        }

        // Labels: the selection, the chapter, route stops, borders, then the rest as room allows.
        let weight = |pl: usize| t.place_weight(self.data, pl);
        let faded = |c: Color, pl: usize| with_alpha(c, c.a * opacity(weight(pl)));
        // A region is labelled only by its most common name, whichever of its names put a mark there (Uz's mark in Edom
        // reads "Edom"; Uz is a tab in the panel).
        let mut named_areas: HashSet<usize> = HashSet::new();
        let mut named = |pl: usize, site: usize| -> usize {
            match self.region_name(site) {
                Some(by) => {
                    named_areas.insert(site);
                    by
                }
                None => pl,
            }
        };
        if let Some(Sel::Place(pl)) = t.selected
            && let Some((p, site, r)) = selected_at
        {
            let pl = named(pl, site);
            let size = label_size(weight(pl), 3.0);
            self.place_label(f, &a.places[pl].name, p, r, size, faded(Color::WHITE, pl), &mut taken, &marks);
        }
        for &(mark, verse, p, r, pl, site, c) in &chapter_labels {
            let by = named(pl, site);
            let mark = if by == pl { mark } else { "" };
            let w = t.weight(self.data, by, c);
            let size = label_size(w, 2.0);
            let s = format!("{}{mark} \u{b7} {verse}", a.places[by].name);
            self.place_label(f, &s, p, r, size, with_alpha(GOLD, opacity(w)), &mut taken, &marks);
        }
        for &(pl, p) in &stops_drawn {
            let pl = t.best_site(self.data, pl).map_or(pl, |(site, _)| named(pl, site));
            let size = label_size(weight(pl), 0.5);
            self.place_label(f, &a.places[pl].name, p, 2.8, size, faded(INK, pl), &mut taken, &marks);
        }
        for (fi, (x, y), lit) in area_labels {
            let ft = &a.features[fi];
            // Named as the place it is (the text's name), not as the site; once.
            if lit && !named_areas.contains(&fi) && let Some(pl) = self.region_name(fi) {
                self.label(f, &a.places[pl].name.to_uppercase(), self.screen(x, y), 14.0, fainter(sure(hue(&ft.id), self.area_weight(fi)), 0.95), &mut taken, &marks);
            }
        }

        // Every other place, as a dot with its name, the weightiest first: only where both have room, so no mark goes
        // unnamed and no name is crowded by a mark.
        // Which they are, and where their names go, is laid out once for the whole map (see [`MapTab::layout`]); here
        // they give way only to what is drawn for the selection, the chapter and the routes.
        let mut shown = Vec::new();
        let layout = if t.layers.places { t.layout(self.data) } else { Rc::default() };
        let margin = 200.0;
        for &(pl, by, side) in layout.iter() {
            let Some((fi, c)) = t.best_site(self.data, pl) else { continue };
            let Some((x, y)) = a.features[fi].anchor() else { continue };
            let p = self.screen(x, y);
            if p.x < -margin || p.y < -margin || p.x > self.size.width + margin || p.y > self.size.height + margin {
                continue;
            }
            let w = t.weight(self.data, pl, c);
            let r = mark_radius(w);
            let mark = self.mark_box(p, r);
            if taken.iter().chain(&marks).any(|t| t.intersects(&mark)) {
                continue;
            }
            let size = label_size(weight(by), 0.0);
            let Some(spot) = self.label_spot_from(&a.places[by].name, p, r, size, side, &taken, &marks) else { continue };
            let g = place_glyph(a, pl, fi);
            draw_glyph(f, g, p, r, sure(glyph_color(g), w));
            marks.push(mark);
            self.place_label_at(f, &a.places[by].name, p, size, faded(Color::from_rgba(0.92, 0.9, 0.84, 0.9), by), spot, &mut taken);
            shown.push(pl);
        }
        *t.shown_dots.borrow_mut() = shown;

        // What the cursor is over.
        if let (Some(Sel::Place(pl)), Some(fi)) = (t.hover, t.hover_site)
            && t.site != Some(fi)
            && !a.features[fi].shapes.iter().any(|s| matches!(s.geom, Geom::Areas(_)))
            && let Some((x, y)) = a.features[fi].anchor()
        {
            let p = self.screen(x, y);
            f.stroke(&Path::circle(p, mark_radius(t.place_weight(self.data, pl)) + 3.5), Stroke::default().with_color(with_alpha(Color::WHITE, 0.6)).with_width(1.0));
        }
    }

    /// A proposed site of a place, in gold, its mark for the kind of place, as bold as its weight; with
    /// the area it is "near" or "in", when the atlas gives one and `area` asks for it (for the selected place).
    #[allow(clippy::too_many_arguments)]
    /// Returns the mark's radius.
    fn site(&self, f: &mut Frame, a: &Atlas, place: usize, feature: usize, c: Confidence, p: Point, best: bool, unsure: bool, area: bool) -> f32 {
        if area
            && let Some(i) = a.places[place].identifications.iter().find(|i| i.feature == feature)
            && let Some(m) = i.radius_m
        {
            let lat = a.features[feature].anchor().map_or(0.0, |(_, y)| y);
            let r = (m / self.tab.meters_per_px(lat)) as f32;
            if r > 4.0 {
                let circle = Path::circle(p, r);
                f.fill(&circle, with_alpha(GOLD, 0.08));
                f.stroke(&circle, Stroke { line_dash: LineDash { segments: &[4.0, 4.0], offset: 0 }, ..Stroke::default().with_color(with_alpha(GOLD, 0.6)).with_width(1.0) });
            }
        }
        // A verse that may mean another place is one step less sure.
        let c = if unsure { less_sure(c) } else { c };
        let r = self.site_radius(place, c, best);
        draw_glyph(f, place_glyph(a, place, feature), p, r, sure(GOLD, self.tab.weight(self.data, place, c)));
        r
    }

    /// The radius of a site's mark: a little larger for a place's likeliest site.
    fn site_radius(&self, place: usize, c: Confidence, best: bool) -> f32 {
        mark_radius(self.tab.weight(self.data, place, c)) + if best { 1.5 } else { 0.5 }
    }
}
