//! A JS `RegExp` object without the `v` flag: its `lastIndex`, `exec`, `test`, and the
//! `String.prototype` methods that take one (`match`, `replace`, `replaceAll`).
//!
//! The engine is [`jsre`], which parses, matches and reports errors as
//! V8 does. Compiled programs are cached by source and flags, as V8 caches them, so code that
//! builds the same `new RegExp(...)` on every call compiles it once. Each `new` still gets its own
//! `lastIndex`, which is what makes a `g` or `y` regex stateful across calls.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::error::{JsError, JsResult, Kind};
use crate::jsre;
use crate::string::{self as jstr, S};

/// A `RegExp` object: shared by every holder, as a JS object is.
#[derive(Clone)]
pub struct Rx(Rc<RefCell<jsre::RegExp>>);

/// One cached `new RegExp(source, flags)`: the program (with `lastIndex` 0) or the error.
struct Entry {
    source: S,
    flags: String,
    made: Result<jsre::RegExp, JsError>,
}

/// Entries by a hash of source and flags, so a lookup allocates nothing.
type Cache = HashMap<u64, Vec<Entry>>;

thread_local! {
    static CACHE: RefCell<(Cache, usize)> = RefCell::new((HashMap::new(), 0));
}

/// Entries kept before the cache starts over: user masks can bring a new source on every call.
const CACHE_LIMIT: usize = 4096;

/// A fast hash of strings (FxHash's step) for caches whose keys are compared in full on a hit.
#[derive(Default)]
pub struct Fx(u64);

impl Fx {
    fn step(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    /// Adds a string and its length, so `["ab", "c"]` and `["a", "bc"]` differ.
    pub fn add(&mut self, s: &[u16]) {
        self.step(s.len() as u64);
        for &c in s {
            self.step(u64::from(c));
        }
    }

    pub fn add_count(&mut self, n: usize) {
        self.step(n as u64);
    }

    pub fn finish(&self) -> u64 {
        self.0
    }
}

fn key(source: &[u16], flags: &str) -> u64 {
    let mut h = Fx::default();
    h.add(source);
    for b in flags.bytes() {
        h.add_count(usize::from(b));
    }
    h.finish()
}

fn js_error(e: jsre::JsError) -> JsError {
    JsError::new(
        match e.kind {
            jsre::ErrorKind::SyntaxError => Kind::SyntaxError,
            jsre::ErrorKind::TypeError => Kind::TypeError,
            jsre::ErrorKind::RangeError => Kind::RangeError,
        },
        e.message,
    )
}

/// `new RegExp(source, flags)`, with `flags` already checked to be distinct flags of `gimsuy`.
pub fn new(source: &[u16], flags: &str) -> JsResult<Rx> {
    let k = key(source, flags);
    let made = CACHE.with(|cell| {
        let mut cell = cell.borrow_mut();
        let (cache, count) = &mut *cell;
        if let Some(found) = cache
            .get(&k)
            .and_then(|list| list.iter().find(|e| e.source == source && e.flags == flags))
        {
            return found.made.clone();
        }
        let made = jsre::RegExp::new(source, flags).map_err(js_error);
        if *count >= CACHE_LIMIT {
            cache.clear();
            *count = 0;
        }
        *count += 1;
        cache.entry(k).or_default().push(Entry {
            source: source.to_vec(),
            flags: flags.to_string(),
            made: made.clone(),
        });
        made
    })?;
    Ok(Rx(Rc::new(RefCell::new(made))))
}

/// One match: where it is, and the ranges of its captures (group 0 is the whole match).
pub struct Match {
    pub index: usize,
    pub end: usize,
    pub groups: Vec<Option<(usize, usize)>>,
}

impl Match {
    /// The text of group `i`, or `None` where it did not take part (`undefined`).
    pub fn text(&self, input: &[u16], i: usize) -> Option<S> {
        self.groups
            .get(i)
            .copied()
            .flatten()
            .map(|(a, b)| input[a..b].to_vec())
    }
}

/// `RegExpBuiltinExec`: a `g` or `y` regex starts at `lastIndex` and moves it.
pub fn exec_match(re: &Rx, s: &[u16]) -> JsResult<Option<Match>> {
    let found = re.0.borrow_mut().try_exec(s).map_err(js_error)?;
    Ok(found.map(|m| Match {
        index: m.index,
        end: m.end,
        groups: m.captures,
    }))
}

/// The values of `regExp.exec(s)`: each group's text, `None` for `undefined`.
pub struct Exec {
    groups: Vec<Option<S>>,
}

impl Exec {
    pub fn group(&self, i: usize) -> Option<S> {
        self.groups.get(i).cloned().flatten()
    }
}

/// `regExp.exec(s)`.
pub fn exec(re: &Rx, s: &[u16]) -> JsResult<Option<Exec>> {
    Ok(exec_match(re, s)?.map(|m| Exec {
        groups: (0..m.groups.len()).map(|i| m.text(s, i)).collect(),
    }))
}

/// `regExp.test(s)`: `lastIndex` moves as for `exec`, and no match is built.
pub fn test(re: &Rx, s: &[u16]) -> JsResult<bool> {
    re.0.borrow_mut().try_test(s).map_err(js_error)
}

/// `s.match(regExp)`: for a `g` regex every matched text, otherwise the groups of one `exec`.
pub fn str_match(s: &[u16], re: &Rx) -> JsResult<Option<Vec<Option<S>>>> {
    let found = jsre::try_match(s, &mut re.0.borrow_mut()).map_err(js_error)?;
    Ok(found.map(|r| match r {
        jsre::MatchResult::All(all) => all.into_iter().map(Some).collect(),
        jsre::MatchResult::Single(m) => (0..m.captures.len())
            .map(|i| m.group(s, i).map(<[u16]>::to_vec))
            .collect(),
    }))
}

/// Whether `s.match(regExp)` is not `null`.
pub fn matches(s: &[u16], re: &Rx) -> JsResult<bool> {
    let mut re = re.0.borrow_mut();
    if !re.global() {
        // One `exec`, which `test` runs too: `lastIndex` moves the same way and no match is built.
        return re.try_test(s).map_err(js_error);
    }
    Ok(jsre::try_match(s, &mut re).map_err(js_error)?.is_some())
}

/// A string V8 cannot make: longer than its maximum length.
fn checked(out: S) -> JsResult<S> {
    if out.len() as f64 > jstr::MAX_LENGTH {
        return Err(JsError::range("Invalid string length"));
    }
    Ok(out)
}

/// `s.replace(regExp, replacement)` (and `replaceAll` for a `g` regex).
pub fn replace(s: &[u16], re: &Rx, replacement: &[u16]) -> JsResult<S> {
    checked(jsre::try_replace(s, &mut re.0.borrow_mut(), replacement).map_err(js_error)?)
}

/// `s.replace(regExp, fn)`, where `fn` gets the matched text and returns what replaces it.
pub fn replace_fn(s: &[u16], re: &Rx, mut f: impl FnMut(&[u16]) -> S) -> JsResult<S> {
    let mut call = |m: &jsre::Match, input: &[u16]| f(m.as_slice(input));
    checked(jsre::try_replace_fn(s, &mut re.0.borrow_mut(), &mut call).map_err(js_error)?)
}
