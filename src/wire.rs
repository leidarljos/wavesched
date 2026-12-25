//! Optional Cap'n Proto encoding of the plan input, the wave plan and the
//! merge order plan.
//!
//! The bodies follow `schema/wavesched.capnp`.
//! Each body is one unpacked Cap'n Proto frame.
//! The encoder writes a single segment.
//! The decoder reads frames of up to 511 segments, the limit of the C++ and Rust
//! Cap'n Proto readers, and follows near, backward, far and double-far pointers.
//!
//! The decoder refuses a body above [`MAX_BODY_BYTES`] before it reads it.
//! It then follows every pointer of the body, and applies
//! [`TRAVERSAL_LIMIT_IN_WORDS`] and [`NESTING_LIMIT`], before it reads a field.
//! An unknown pointer field counts toward both limits.
//! Every pointer field is required, except `WorkItem.project` and `WorkItem.parent`,
//! whose omitted Text decodes as `None`.
//! A title, a reason and a scope string can be any text.
//! `PlannedShard.scopes`, `Wait.shared`, `MergeStep.builds` and `SavedWork.resources`
//! can be any text too, and are kept as written.
//! Every other Text is an identifier, and both sides refuse an identifier with
//! leading or trailing whitespace or a control character.
//! `WorkItem.scopes` and `LiveHold.scopes` are written with [`ResourceScope::as_str`]
//! and read with [`ResourceScope::parse`].

use std::borrow::Cow;

use crate::cpm::{CpmNode, CpmReport};
use crate::fence::Wait;
use crate::merge_order::{MergeOrderPlan, MergeStep, SavedWork};
use crate::scope::ResourceScope;
use crate::{LiveHold, PlannedShard, PlannedWave, UnscopedPolicy, WaveConfig, WavePlan, WorkItem};

/// The schema version that this crate writes and accepts on PlanInput and WavePlan.
pub const SCHEMA_VERSION: u16 = 1;

/// Hard upper bound, in bytes, on one encoded PlanInput, WavePlan or MergeOrderPlan.
pub const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

/// Traversal limit, in words, that the decoder applies to one body.
pub const TRAVERSAL_LIMIT_IN_WORDS: usize = 1_048_576;

/// Nesting limit, in pointer levels, that the decoder applies to one body.
///
/// The root struct is level 1.
/// Each nested struct, each list and each text is one more level, and a struct
/// inside a list is one level below that list.
/// The deepest path in `schema/wavesched.capnp` is seven levels.
pub const NESTING_LIMIT: usize = 16;

const WORD_BYTES: usize = 8;
const MAX_SEGMENTS: usize = 511;

const KIND_STRUCT: u64 = 0;
const KIND_LIST: u64 = 1;
const KIND_FAR: u64 = 2;
const FAR_DOUBLE: u64 = 4;

const ELEM_VOID: u64 = 0;
const ELEM_BYTE: u64 = 2;
const ELEM_POINTER: u64 = 6;
const ELEM_COMPOSITE: u64 = 7;

const MAX_LIST_COUNT: u64 = 0x1fff_ffff;

/// Plan input carried by PlanInput in `schema/wavesched.capnp`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlanInput {
    /// Work items to plan.
    pub items: Vec<WorkItem>,
    /// Live claims that fence work.
    pub live_holds: Vec<LiveHold>,
    /// Wave configuration.
    pub config: WaveConfig,
}

/// Why a Cap'n Proto body was refused.
///
/// A field is named as in the schema, such as `CpmReport.criticalPath`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum WireError {
    /// The body is larger than [`MAX_BODY_BYTES`].
    TooLarge {
        /// Length of the body in bytes.
        len: usize,
        /// Ceiling in bytes.
        limit: usize,
    },
    /// The body is not one well-formed Cap'n Proto frame.
    Malformed(Cow<'static, str>),
    /// Bytes follow the Cap'n Proto frame.
    TrailingBytes,
    /// The root carries a schema version this crate does not accept.
    SchemaVersion(u16),
    /// A required pointer field is omitted.
    Omitted(Cow<'static, str>),
    /// An enum field carries unset or an unknown value.
    UnsetEnum(Cow<'static, str>),
    /// An identifier has leading or trailing whitespace or a control character.
    Identifier(Cow<'static, str>),
    /// The body exceeds [`TRAVERSAL_LIMIT_IN_WORDS`].
    TraversalLimit,
    /// The body exceeds [`NESTING_LIMIT`].
    NestingLimit,
    /// A value does not fit the Rust type or the wire field that stores it.
    Range(Cow<'static, str>),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { len, limit } => {
                write!(
                    f,
                    "capnp body of {len} bytes exceeds the {limit}-byte ceiling"
                )
            }
            Self::Malformed(why) => write!(f, "malformed capnp body: {why}"),
            Self::TrailingBytes => f.write_str("trailing bytes after the capnp frame"),
            Self::SchemaVersion(v) => write!(f, "unsupported capnp schema version {v}"),
            Self::Omitted(field) => write!(f, "required capnp field {field} is omitted"),
            Self::UnsetEnum(field) => {
                write!(f, "capnp field {field} has an unset or unknown value")
            }
            Self::Identifier(field) => write!(f, "capnp identifier {field} is not valid"),
            Self::TraversalLimit => f.write_str("capnp body exceeds the traversal limit"),
            Self::NestingLimit => f.write_str("capnp body exceeds the nesting limit"),
            Self::Range(field) => write!(f, "capnp field {field} is out of range"),
        }
    }
}

impl std::error::Error for WireError {}

type WireResult<T> = Result<T, WireError>;

const fn malformed(why: &'static str) -> WireError {
    WireError::Malformed(Cow::Borrowed(why))
}

/// Data words and pointer count of one struct, as `capnp compile -ocapnp` reports them.
#[derive(Clone, Copy)]
struct Shape {
    data: u16,
    ptrs: u16,
}

impl Shape {
    fn words(self) -> usize {
        usize::from(self.data) + usize::from(self.ptrs)
    }
}

const PLAN_INPUT: Shape = Shape { data: 1, ptrs: 3 };
const WORK_ITEM: Shape = Shape { data: 2, ptrs: 6 };
const LIVE_HOLD: Shape = Shape { data: 0, ptrs: 3 };
const WAVE_CONFIG: Shape = Shape { data: 2, ptrs: 0 };
const PLANNED_SHARD: Shape = Shape { data: 3, ptrs: 2 };
const PLANNED_WAVE: Shape = Shape { data: 3, ptrs: 1 };
const WAIT: Shape = Shape { data: 0, ptrs: 3 };
const CPM_NODE: Shape = Shape { data: 10, ptrs: 1 };
const EDGE_PAIR: Shape = Shape { data: 0, ptrs: 2 };
const CPM_REPORT: Shape = Shape { data: 5, ptrs: 5 };
const WAVE_PLAN: Shape = Shape { data: 1, ptrs: 4 };
const MERGE_ORDER_PLAN: Shape = Shape { data: 0, ptrs: 3 };
const MERGE_STEP: Shape = Shape { data: 1, ptrs: 5 };
const SAVED_WORK: Shape = Shape { data: 0, ptrs: 2 };

fn check_identifier(field: &'static str, value: &str) -> WireResult<()> {
    if value.trim() != value || value.chars().any(char::is_control) {
        return Err(WireError::Identifier(field.into()));
    }
    Ok(())
}

fn to_u64(field: &'static str, value: usize) -> WireResult<u64> {
    u64::try_from(value).map_err(|_| WireError::Range(field.into()))
}

fn to_usize(field: &'static str, value: u64) -> WireResult<usize> {
    usize::try_from(value).map_err(|_| WireError::Range(field.into()))
}

fn list_count(field: &'static str, len: usize) -> WireResult<u64> {
    match to_u64(field, len)? {
        n if n > MAX_LIST_COUNT => Err(WireError::Range(field.into())),
        n => Ok(n),
    }
}

fn struct_pointer(offset: usize, shape: Shape) -> u64 {
    KIND_STRUCT
        | ((offset as u64 & 0x3fff_ffff) << 2)
        | (u64::from(shape.data) << 32)
        | (u64::from(shape.ptrs) << 48)
}

fn list_pointer(offset: usize, elem: u64, count: u64) -> u64 {
    KIND_LIST | ((offset as u64 & 0x3fff_ffff) << 2) | (elem << 32) | (count << 35)
}

/// Where the data words and the pointers of one struct start in the encoder.
#[derive(Clone, Copy)]
struct Slot {
    data: usize,
    ptrs: usize,
}

impl Slot {
    fn word(self, index: usize) -> usize {
        self.data + index
    }

    fn ptr(self, index: usize) -> usize {
        self.ptrs + index
    }
}

/// Writes one Text, or one identifier, into the pointer at the given word.
type PutText = fn(&mut Encoder, usize, &'static str, &str) -> WireResult<()>;

/// Single-segment writer that allocates each object after the pointer to it.
///
/// Pointers are written in schema order, depth first, which is the order that
/// `capnp encode` follows for a text message that lists the fields in schema order.
struct Encoder {
    words: Vec<u64>,
}

impl Encoder {
    fn new() -> Self {
        Self { words: vec![0] }
    }

    fn alloc(&mut self, n: usize) -> usize {
        let at = self.words.len();
        self.words.resize(at + n, 0);
        at
    }

    fn init_struct(&mut self, at: usize, shape: Shape) -> Slot {
        let target = self.alloc(shape.words());
        self.words[at] = struct_pointer(target - at - 1, shape);
        Slot {
            data: target,
            ptrs: target + usize::from(shape.data),
        }
    }

    fn init_struct_list(
        &mut self,
        at: usize,
        field: &'static str,
        shape: Shape,
        n: usize,
    ) -> WireResult<impl Iterator<Item = Slot>> {
        let width = shape.words();
        let words = n.checked_mul(width).ok_or(WireError::Range(field.into()))?;
        let count = list_count(field, n)?;
        let tag = self.alloc(1 + words);
        self.words[at] = list_pointer(tag - at - 1, ELEM_COMPOSITE, list_count(field, words)?);
        self.words[tag] = struct_pointer(count as usize, shape);
        Ok((0..n).map(move |i| {
            let data = tag + 1 + i * width;
            Slot {
                data,
                ptrs: data + usize::from(shape.data),
            }
        }))
    }

    fn put_text(&mut self, at: usize, field: &'static str, value: &str) -> WireResult<()> {
        let bytes = value.as_bytes();
        let len = list_count(field, bytes.len() + 1)?;
        let target = self.alloc((bytes.len() + 1).div_ceil(WORD_BYTES));
        self.words[at] = list_pointer(target - at - 1, ELEM_BYTE, len);
        for (i, chunk) in bytes.chunks(WORD_BYTES).enumerate() {
            let mut word = [0u8; WORD_BYTES];
            word[..chunk.len()].copy_from_slice(chunk);
            self.words[target + i] = u64::from_le_bytes(word);
        }
        Ok(())
    }

    fn put_id(&mut self, at: usize, field: &'static str, value: &str) -> WireResult<()> {
        check_identifier(field, value)?;
        self.put_text(at, field, value)
    }

    fn put_list<'a>(
        &mut self,
        at: usize,
        field: &'static str,
        values: impl ExactSizeIterator<Item = &'a str>,
        put: PutText,
    ) -> WireResult<()> {
        let count = list_count(field, values.len())?;
        let target = self.alloc(values.len());
        self.words[at] = list_pointer(target - at - 1, ELEM_POINTER, count);
        for (i, value) in values.enumerate() {
            put(self, target + i, field, value)?;
        }
        Ok(())
    }

    fn put_ids<'a>(
        &mut self,
        at: usize,
        field: &'static str,
        values: impl ExactSizeIterator<Item = &'a str>,
    ) -> WireResult<()> {
        self.put_list(at, field, values, Self::put_id)
    }

    fn put_texts<'a>(
        &mut self,
        at: usize,
        field: &'static str,
        values: impl ExactSizeIterator<Item = &'a str>,
    ) -> WireResult<()> {
        self.put_list(at, field, values, Self::put_text)
    }

    fn put_id_rows(
        &mut self,
        at: usize,
        field: &'static str,
        rows: &[Vec<String>],
    ) -> WireResult<()> {
        let count = list_count(field, rows.len())?;
        let target = self.alloc(rows.len());
        self.words[at] = list_pointer(target - at - 1, ELEM_POINTER, count);
        for (i, row) in rows.iter().enumerate() {
            self.put_ids(target + i, field, row.iter().map(String::as_str))?;
        }
        Ok(())
    }

    fn finish(self) -> WireResult<Vec<u8>> {
        let len = WORD_BYTES + self.words.len() * WORD_BYTES;
        if len > MAX_BODY_BYTES {
            return Err(WireError::TooLarge {
                len,
                limit: MAX_BODY_BYTES,
            });
        }
        let mut out = Vec::with_capacity(len);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(self.words.len() as u32).to_le_bytes());
        for word in &self.words {
            out.extend_from_slice(&word.to_le_bytes());
        }
        Ok(out)
    }
}

const TRUNCATED: WireError = malformed("truncated frame");
const OUTSIDE: WireError = malformed("pointer outside its segment");

/// Target word of the struct or list pointer at word `at`.
fn near_target(at: usize, pointer: u64) -> i64 {
    at as i64 + 1 + i64::from(pointer as i32 >> 2)
}

/// Segment and word that a far pointer names.
fn far_target(pointer: u64) -> (usize, usize) {
    ((pointer >> 32) as usize, (pointer as u32 >> 3) as usize)
}

/// Data words and pointers in a struct pointer or a struct list tag.
fn struct_size(pointer: u64) -> (usize, usize) {
    ((pointer >> 32) as u16 as usize, (pointer >> 48) as usize)
}

/// The segments of one frame.
struct Frame<'a> {
    segments: Vec<&'a [u8]>,
}

impl<'a> Frame<'a> {
    fn open(body: &'a [u8]) -> WireResult<Self> {
        if body.len() > MAX_BODY_BYTES {
            return Err(WireError::TooLarge {
                len: body.len(),
                limit: MAX_BODY_BYTES,
            });
        }
        // The segment table is u32 values: the segment count minus one, then
        // the words of each segment. It is padded to a whole word.
        let entry = |index: usize| {
            body.chunks_exact(4)
                .nth(index)
                .and_then(|bytes| bytes.try_into().ok())
                .map(|bytes| u32::from_le_bytes(bytes) as usize)
                .ok_or(TRUNCATED)
        };
        let count = entry(0)?.saturating_add(1);
        if count > MAX_SEGMENTS {
            return Err(malformed("too many segments"));
        }
        let table = (count / 2 + 1) * WORD_BYTES;
        let mut rest = body.get(table..).ok_or(TRUNCATED)?;
        let mut segments = Vec::with_capacity(count);
        for index in 1..=count {
            let size = entry(index)?.saturating_mul(WORD_BYTES);
            let (segment, tail) = rest.split_at_checked(size).ok_or(TRUNCATED)?;
            segments.push(segment);
            rest = tail;
        }
        if !rest.is_empty() {
            return Err(WireError::TrailingBytes);
        }
        Ok(Self { segments })
    }

    /// Checks every pointer of the frame, then returns the root struct.
    fn root(&self) -> WireResult<Object<'_>> {
        let root = self
            .object(0, 0)?
            .ok_or(WireError::Omitted(Cow::Borrowed("root")))?;
        // The root pointer is one word.
        let mut budget = TRAVERSAL_LIMIT_IN_WORDS - 1;
        root.check(1, &mut budget)?;
        root.expect(Kind::Struct)
    }

    fn word(&self, segment: usize, at: usize) -> WireResult<u64> {
        self.segments
            .get(segment)
            .and_then(|bytes| bytes.chunks_exact(WORD_BYTES).nth(at))
            .and_then(|bytes| bytes.try_into().ok())
            .map(u64::from_le_bytes)
            .ok_or(OUTSIDE)
    }

    /// Returns `start` as an index when `words` words from it are in `segment`.
    fn span(&self, segment: usize, start: i64, words: usize) -> WireResult<usize> {
        let size = self.segments.get(segment).ok_or(OUTSIDE)?.len() / WORD_BYTES;
        usize::try_from(start)
            .ok()
            .filter(|start| size.checked_sub(*start).is_some_and(|room| words <= room))
            .ok_or(OUTSIDE)
    }

    /// Resolves the pointer at word `at`, or returns `None` when it is null.
    fn object(&self, segment: usize, at: usize) -> WireResult<Option<Object<'_>>> {
        let pointer = self.word(segment, at)?;
        if pointer == 0 {
            return Ok(None);
        }
        // A far pointer names a landing pad. The pad is one near pointer, or a
        // far pointer to the content and a tag word that describes it.
        let (tag, segment, start, pad_words) = if pointer & 3 != KIND_FAR {
            (pointer, segment, near_target(at, pointer), 0)
        } else {
            let (pad_segment, pad) = far_target(pointer);
            let landing = self.word(pad_segment, pad)?;
            if pointer & FAR_DOUBLE == 0 {
                (landing, pad_segment, near_target(pad, landing), 1)
            } else if landing & (3 | FAR_DOUBLE) == KIND_FAR {
                let (segment, start) = far_target(landing);
                (self.word(pad_segment, pad + 1)?, segment, start as i64, 2)
            } else {
                return Err(malformed("landing pad is not a far pointer"));
            }
        };
        let object = match tag & 3 {
            KIND_STRUCT => self.struct_object(tag, segment, start)?,
            KIND_LIST => self.list_object(tag, segment, start)?,
            _ => return Err(malformed("unsupported pointer")),
        };
        Ok(Some(Object {
            cost: object.cost + pad_words,
            ..object
        }))
    }

    fn struct_object(&self, tag: u64, segment: usize, start: i64) -> WireResult<Object<'_>> {
        let (data_words, pointers) = struct_size(tag);
        let cost = data_words + pointers;
        Ok(Object {
            frame: self,
            kind: Kind::Struct,
            segment,
            start: self.span(segment, start, cost)?,
            len: 1,
            data_words,
            pointers,
            cost,
        })
    }

    fn list_object(&self, tag: u64, segment: usize, start: i64) -> WireResult<Object<'_>> {
        let elem = (tag >> 32) & 7;
        let count = (tag >> 35) as usize;
        let (kind, bits, pointers) = match elem {
            ELEM_COMPOSITE => return self.struct_list_object(count, segment, start),
            ELEM_POINTER => (Kind::Pointers, 64, 1),
            ELEM_BYTE => (Kind::Bytes, 8, 0),
            _ => (Kind::Other, [0, 1, 8, 16, 32, 64][elem as usize], 0),
        };
        let words = (count as u64 * bits).div_ceil(64) as usize;
        Ok(Object {
            frame: self,
            kind,
            segment,
            start: self.span(segment, start, words)?,
            len: count,
            data_words: 0,
            pointers,
            // Void elements take no words, so each one is charged as a word.
            cost: if elem == ELEM_VOID { count } else { words },
        })
    }

    fn struct_list_object(
        &self,
        words: usize,
        segment: usize,
        start: i64,
    ) -> WireResult<Object<'_>> {
        let tag_at = self.span(segment, start, words + 1)?;
        let tag = self.word(segment, tag_at)?;
        let len = (tag as u32 >> 2) as usize;
        let (data_words, pointers) = struct_size(tag);
        let width = data_words + pointers;
        if tag & 3 != KIND_STRUCT || len as u64 * width as u64 > words as u64 {
            return Err(malformed("struct list tag"));
        }
        Ok(Object {
            frame: self,
            kind: Kind::Structs,
            segment,
            start: tag_at + 1,
            len,
            data_words,
            pointers,
            // Empty structs take no words, so each one is charged as a word.
            cost: 1 + words + if width == 0 { len } else { 0 },
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Struct,
    /// A list of structs.
    Structs,
    /// A list of pointers.
    Pointers,
    /// A list of bytes, such as a text.
    Bytes,
    /// A list that no field of the schema uses.
    Other,
}

/// A struct or a list whose words are all inside its segment.
///
/// A struct has one element. An element of a pointer list is one pointer.
#[derive(Clone, Copy)]
struct Object<'a> {
    frame: &'a Frame<'a>,
    kind: Kind,
    segment: usize,
    /// First word of the first element.
    start: usize,
    /// Number of elements.
    len: usize,
    /// Data words of each element.
    data_words: usize,
    /// Pointers of each element.
    pointers: usize,
    /// Words that this object charges to the traversal limit.
    cost: usize,
}

impl<'a> Object<'a> {
    /// Follows every pointer below this object and applies both limits.
    fn check(self, level: usize, budget: &mut usize) -> WireResult<()> {
        let level = level + usize::from(self.kind == Kind::Structs && self.len > 0);
        if level > NESTING_LIMIT {
            return Err(WireError::NestingLimit);
        }
        *budget = budget
            .checked_sub(self.cost)
            .ok_or(WireError::TraversalLimit)?;
        if self.pointers == 0 {
            return Ok(());
        }
        for element in self.elements() {
            for index in 0..self.pointers {
                if let Some(child) = element.pointer(index)? {
                    child.check(level + 1, budget)?;
                }
            }
        }
        Ok(())
    }

    fn elements(self) -> impl Iterator<Item = Self> {
        let width = self.data_words + self.pointers;
        (0..self.len).map(move |index| Self {
            kind: Kind::Struct,
            start: self.start + index * width,
            len: 1,
            ..self
        })
    }

    fn expect(self, kind: Kind) -> WireResult<Self> {
        if self.kind == kind {
            Ok(self)
        } else {
            Err(malformed("pointer of another kind"))
        }
    }

    /// Data word `word`, or 0 when the sender's struct is shorter.
    fn uint(self, word: usize) -> WireResult<u64> {
        if word < self.data_words {
            self.frame.word(self.segment, self.start + word)
        } else {
            Ok(0)
        }
    }

    fn bit(self, word: usize, bit: u32) -> WireResult<bool> {
        Ok(self.uint(word)? >> bit & 1 != 0)
    }

    fn size(self, word: usize, field: &'static str) -> WireResult<usize> {
        to_usize(field, self.uint(word)?)
    }

    /// Pointer `index`, or `None` when it is null or the struct is shorter.
    fn pointer(self, index: usize) -> WireResult<Option<Self>> {
        if index < self.pointers {
            self.frame
                .object(self.segment, self.start + self.data_words + index)
        } else {
            Ok(None)
        }
    }

    fn required(self, index: usize, kind: Kind, field: &'static str) -> WireResult<Self> {
        self.pointer(index)?
            .ok_or(WireError::Omitted(field.into()))?
            .expect(kind)
    }

    fn text(self, index: usize, field: &'static str) -> WireResult<&'a str> {
        let list = self.required(index, Kind::Bytes, field)?;
        let start = list.start * WORD_BYTES;
        self.frame.segments[list.segment][start..start + list.len]
            .strip_suffix(&[0])
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or(malformed("text is not UTF-8 with a final NUL"))
    }

    fn id(self, index: usize, field: &'static str) -> WireResult<String> {
        let value = self.text(index, field)?;
        check_identifier(field, value)?;
        Ok(value.to_string())
    }

    fn optional_id(self, index: usize, field: &'static str) -> WireResult<Option<String>> {
        match self.pointer(index)? {
            Some(_) => self.id(index, field).map(Some),
            None => Ok(None),
        }
    }

    fn list<T>(
        self,
        index: usize,
        kind: Kind,
        field: &'static str,
        read: impl Fn(Self) -> WireResult<T>,
    ) -> WireResult<Vec<T>> {
        self.required(index, kind, field)?
            .elements()
            .map(read)
            .collect()
    }

    fn structs<T>(
        self,
        index: usize,
        field: &'static str,
        read: impl Fn(Self) -> WireResult<T>,
    ) -> WireResult<Vec<T>> {
        self.list(index, Kind::Structs, field, read)
    }

    fn texts(self, index: usize, field: &'static str) -> WireResult<Vec<String>> {
        self.list(index, Kind::Pointers, field, |element| {
            Ok(element.text(0, field)?.to_string())
        })
    }

    fn ids(self, index: usize, field: &'static str) -> WireResult<Vec<String>> {
        self.list(index, Kind::Pointers, field, |element| element.id(0, field))
    }

    fn id_lists(self, index: usize, field: &'static str) -> WireResult<Vec<Vec<String>>> {
        self.list(index, Kind::Pointers, field, |element| {
            element.ids(0, field)
        })
    }

    fn scopes(self, index: usize, field: &'static str) -> WireResult<Vec<ResourceScope>> {
        self.list(index, Kind::Pointers, field, |element| {
            Ok(ResourceScope::parse(element.text(0, field)?))
        })
    }
}

fn check_version(root: Object<'_>) -> WireResult<()> {
    match root.uint(0)? as u16 {
        SCHEMA_VERSION => Ok(()),
        version => Err(WireError::SchemaVersion(version)),
    }
}

fn unscoped_code(policy: UnscopedPolicy) -> u64 {
    match policy {
        UnscopedPolicy::Warn => 1,
        UnscopedPolicy::Serialize => 2,
        UnscopedPolicy::ProjectLock => 3,
    }
}

fn unscoped_policy(code: u16) -> WireResult<UnscopedPolicy> {
    match code {
        1 => Ok(UnscopedPolicy::Warn),
        2 => Ok(UnscopedPolicy::Serialize),
        3 => Ok(UnscopedPolicy::ProjectLock),
        _ => Err(WireError::UnsetEnum(Cow::Borrowed("WaveConfig.unscoped"))),
    }
}

fn put_work_item(enc: &mut Encoder, s: Slot, item: &WorkItem) -> WireResult<()> {
    enc.words[s.word(0)] = u64::from(item.priority) | (u64::from(item.inferred_scopes) << 8);
    enc.words[s.word(1)] = item.weight;
    enc.put_id(s.ptr(0), "WorkItem.id", &item.id)?;
    enc.put_text(s.ptr(1), "WorkItem.title", &item.title)?;
    if let Some(project) = &item.project {
        enc.put_id(s.ptr(2), "WorkItem.project", project)?;
    }
    if let Some(parent) = &item.parent {
        enc.put_id(s.ptr(3), "WorkItem.parent", parent)?;
    }
    enc.put_ids(
        s.ptr(4),
        "WorkItem.deps",
        item.deps.iter().map(String::as_str),
    )?;
    let scopes = item.scopes.iter().map(ResourceScope::as_str);
    enc.put_texts(s.ptr(5), "WorkItem.scopes", scopes)
}

fn put_live_hold(enc: &mut Encoder, s: Slot, hold: &LiveHold) -> WireResult<()> {
    enc.put_id(s.ptr(0), "LiveHold.id", &hold.id)?;
    enc.put_id(s.ptr(1), "LiveHold.holder", &hold.holder)?;
    let scopes = hold.scopes.iter().map(ResourceScope::as_str);
    enc.put_texts(s.ptr(2), "LiveHold.scopes", scopes)
}

fn put_config(enc: &mut Encoder, at: usize, config: &WaveConfig) -> WireResult<()> {
    let s = enc.init_struct(at, WAVE_CONFIG);
    enc.words[s.word(0)] = to_u64("WaveConfig.workers", config.workers)?;
    enc.words[s.word(1)] =
        u64::from(config.group_subtrees) | (unscoped_code(config.unscoped) << 16);
    Ok(())
}

fn decode_work_item(item: Object<'_>) -> WireResult<WorkItem> {
    Ok(WorkItem {
        id: item.id(0, "WorkItem.id")?,
        title: item.text(1, "WorkItem.title")?.to_string(),
        project: item.optional_id(2, "WorkItem.project")?,
        parent: item.optional_id(3, "WorkItem.parent")?,
        priority: item.uint(0)? as u8,
        weight: item.uint(1)?,
        deps: item.ids(4, "WorkItem.deps")?,
        scopes: item.scopes(5, "WorkItem.scopes")?,
        inferred_scopes: item.bit(0, 8)?,
    })
}

fn decode_live_hold(hold: Object<'_>) -> WireResult<LiveHold> {
    Ok(LiveHold {
        id: hold.id(0, "LiveHold.id")?,
        holder: hold.id(1, "LiveHold.holder")?,
        scopes: hold.scopes(2, "LiveHold.scopes")?,
    })
}

fn decode_config(config: Object<'_>) -> WireResult<WaveConfig> {
    Ok(WaveConfig {
        workers: config.size(0, "WaveConfig.workers")?,
        group_subtrees: config.bit(1, 0)?,
        unscoped: unscoped_policy((config.uint(1)? >> 16) as u16)?,
    })
}

/// Encode a PlanInput as one unpacked Cap'n Proto frame.
///
/// # Errors
///
/// Returns [`WireError`] when an identifier is not valid or the body exceeds
/// [`MAX_BODY_BYTES`].
pub fn encode_plan_input(input: &PlanInput) -> Result<Vec<u8>, WireError> {
    let mut enc = Encoder::new();
    let root = enc.init_struct(0, PLAN_INPUT);
    enc.words[root.word(0)] = u64::from(SCHEMA_VERSION);
    let n = input.items.len();
    for (s, item) in enc
        .init_struct_list(root.ptr(0), "PlanInput.items", WORK_ITEM, n)?
        .zip(&input.items)
    {
        put_work_item(&mut enc, s, item)?;
    }
    let n = input.live_holds.len();
    for (s, hold) in enc
        .init_struct_list(root.ptr(1), "PlanInput.liveHolds", LIVE_HOLD, n)?
        .zip(&input.live_holds)
    {
        put_live_hold(&mut enc, s, hold)?;
    }
    put_config(&mut enc, root.ptr(2), &input.config)?;
    enc.finish()
}

/// Decode a PlanInput from one unpacked Cap'n Proto frame.
///
/// # Errors
///
/// Returns [`WireError`] when the body breaks a decoding rule of the schema.
pub fn decode_plan_input(bytes: &[u8]) -> Result<PlanInput, WireError> {
    let frame = Frame::open(bytes)?;
    let root = frame.root()?;
    check_version(root)?;
    Ok(PlanInput {
        items: root.structs(0, "PlanInput.items", decode_work_item)?,
        live_holds: root.structs(1, "PlanInput.liveHolds", decode_live_hold)?,
        config: decode_config(root.required(2, Kind::Struct, "PlanInput.config")?)?,
    })
}

fn put_shard(enc: &mut Encoder, s: Slot, shard: &PlannedShard) -> WireResult<()> {
    enc.words[s.word(0)] = to_u64("PlannedShard.index", shard.index)?;
    enc.words[s.word(1)] = shard.weight;
    enc.words[s.word(2)] = u64::from(shard.critical)
        | (u64::from(shard.has_inferred_scopes) << 1)
        | (u64::from(shard.has_unscoped) << 2);
    let items = shard.items.iter().map(String::as_str);
    enc.put_ids(s.ptr(0), "PlannedShard.items", items)?;
    let scopes = shard.scopes.iter().map(String::as_str);
    enc.put_texts(s.ptr(1), "PlannedShard.scopes", scopes)
}

fn put_wave(enc: &mut Encoder, s: Slot, wave: &PlannedWave) -> WireResult<()> {
    enc.words[s.word(0)] = to_u64("PlannedWave.index", wave.index)?;
    enc.words[s.word(1)] = wave.total_weight;
    enc.words[s.word(2)] = wave.max_shard_weight;
    let n = wave.shards.len();
    for (shard_slot, shard) in enc
        .init_struct_list(s.ptr(0), "PlannedWave.shards", PLANNED_SHARD, n)?
        .zip(&wave.shards)
    {
        put_shard(enc, shard_slot, shard)?;
    }
    Ok(())
}

fn put_wait(enc: &mut Encoder, s: Slot, wait: &Wait) -> WireResult<()> {
    enc.put_id(s.ptr(0), "Wait.item", &wait.item)?;
    let holders = wait.holders.iter().map(String::as_str);
    enc.put_ids(s.ptr(1), "Wait.holders", holders)?;
    let shared = wait.shared.iter().map(String::as_str);
    enc.put_texts(s.ptr(2), "Wait.shared", shared)
}

fn put_cpm_node(enc: &mut Encoder, s: Slot, node: &CpmNode) -> WireResult<()> {
    let times = [
        node.weight,
        node.es,
        node.ef,
        node.ls,
        node.lf,
        node.total_float,
        node.free_float,
    ];
    for (i, value) in times.into_iter().enumerate() {
        enc.words[s.word(i)] = value;
    }
    enc.words[s.word(7)] = u64::from(node.critical);
    enc.words[s.word(8)] = to_u64("CpmNode.wave", node.wave)?;
    enc.words[s.word(9)] = to_u64("CpmNode.unblockCount", node.unblock_count)?;
    enc.put_id(s.ptr(0), "CpmNode.id", &node.id)
}

fn put_cpm(enc: &mut Encoder, at: usize, cpm: &CpmReport) -> WireResult<()> {
    let s = enc.init_struct(at, CPM_REPORT);
    enc.words[s.word(0)] = cpm.total_work;
    enc.words[s.word(1)] = cpm.makespan;
    enc.words[s.word(2)] = cpm.work_span_ratio.to_bits();
    enc.words[s.word(3)] = to_u64("CpmReport.maxParallelism", cpm.max_parallelism)?;
    enc.words[s.word(4)] = u64::from(cpm.has_cycle) | (u64::from(cpm.time_overflow) << 1);
    enc.put_id_rows(s.ptr(0), "CpmReport.waves", &cpm.waves)?;
    let path = cpm.critical_path.iter().map(String::as_str);
    enc.put_ids(s.ptr(1), "CpmReport.criticalPath", path)?;
    let n = cpm.nodes.len();
    for (node_slot, node) in enc
        .init_struct_list(s.ptr(2), "CpmReport.nodes", CPM_NODE, n)?
        .zip(&cpm.nodes)
    {
        put_cpm_node(enc, node_slot, node)?;
    }
    let n = cpm.redundant_edges.len();
    for (edge, (from, to)) in enc
        .init_struct_list(s.ptr(3), "CpmReport.redundantEdges", EDGE_PAIR, n)?
        .zip(&cpm.redundant_edges)
    {
        enc.put_id(edge.ptr(0), "EdgePair.from", from)?;
        enc.put_id(edge.ptr(1), "EdgePair.to", to)?;
    }
    let cycle = cpm.cycle_nodes.iter().map(String::as_str);
    enc.put_ids(s.ptr(4), "CpmReport.cycleNodes", cycle)
}

/// Encode a WavePlan as one unpacked Cap'n Proto frame.
///
/// # Errors
///
/// Returns [`WireError`] when an identifier is not valid or the body exceeds
/// [`MAX_BODY_BYTES`].
pub fn encode_wave_plan(plan: &WavePlan) -> Result<Vec<u8>, WireError> {
    let mut enc = Encoder::new();
    let root = enc.init_struct(0, WAVE_PLAN);
    enc.words[root.word(0)] = u64::from(SCHEMA_VERSION);
    let n = plan.waves.len();
    for (s, wave) in enc
        .init_struct_list(root.ptr(0), "WavePlan.waves", PLANNED_WAVE, n)?
        .zip(&plan.waves)
    {
        put_wave(&mut enc, s, wave)?;
    }
    let n = plan.waits.len();
    for (s, wait) in enc
        .init_struct_list(root.ptr(1), "WavePlan.waits", WAIT, n)?
        .zip(&plan.waits)
    {
        put_wait(&mut enc, s, wait)?;
    }
    put_cpm(&mut enc, root.ptr(2), &plan.cpm)?;
    let unscoped = plan.unscoped.iter().map(String::as_str);
    enc.put_ids(root.ptr(3), "WavePlan.unscoped", unscoped)?;
    enc.finish()
}

fn decode_shard(shard: Object<'_>) -> WireResult<PlannedShard> {
    Ok(PlannedShard {
        index: shard.size(0, "PlannedShard.index")?,
        items: shard.ids(0, "PlannedShard.items")?,
        scopes: shard.texts(1, "PlannedShard.scopes")?,
        weight: shard.uint(1)?,
        critical: shard.bit(2, 0)?,
        has_inferred_scopes: shard.bit(2, 1)?,
        has_unscoped: shard.bit(2, 2)?,
    })
}

fn decode_wave(wave: Object<'_>) -> WireResult<PlannedWave> {
    Ok(PlannedWave {
        index: wave.size(0, "PlannedWave.index")?,
        shards: wave.structs(0, "PlannedWave.shards", decode_shard)?,
        total_weight: wave.uint(1)?,
        max_shard_weight: wave.uint(2)?,
    })
}

fn decode_wait(wait: Object<'_>) -> WireResult<Wait> {
    Ok(Wait {
        item: wait.id(0, "Wait.item")?,
        holders: wait.ids(1, "Wait.holders")?,
        shared: wait.texts(2, "Wait.shared")?,
    })
}

fn decode_cpm_node(node: Object<'_>) -> WireResult<CpmNode> {
    Ok(CpmNode {
        id: node.id(0, "CpmNode.id")?,
        weight: node.uint(0)?,
        es: node.uint(1)?,
        ef: node.uint(2)?,
        ls: node.uint(3)?,
        lf: node.uint(4)?,
        total_float: node.uint(5)?,
        free_float: node.uint(6)?,
        critical: node.bit(7, 0)?,
        wave: node.size(8, "CpmNode.wave")?,
        unblock_count: node.size(9, "CpmNode.unblockCount")?,
    })
}

fn decode_edge(edge: Object<'_>) -> WireResult<(String, String)> {
    Ok((edge.id(0, "EdgePair.from")?, edge.id(1, "EdgePair.to")?))
}

fn decode_cpm(cpm: Object<'_>) -> WireResult<CpmReport> {
    Ok(CpmReport {
        total_work: cpm.uint(0)?,
        makespan: cpm.uint(1)?,
        work_span_ratio: f64::from_bits(cpm.uint(2)?),
        max_parallelism: cpm.size(3, "CpmReport.maxParallelism")?,
        waves: cpm.id_lists(0, "CpmReport.waves")?,
        critical_path: cpm.ids(1, "CpmReport.criticalPath")?,
        nodes: cpm.structs(2, "CpmReport.nodes", decode_cpm_node)?,
        redundant_edges: cpm.structs(3, "CpmReport.redundantEdges", decode_edge)?,
        has_cycle: cpm.bit(4, 0)?,
        cycle_nodes: cpm.ids(4, "CpmReport.cycleNodes")?,
        time_overflow: cpm.bit(4, 1)?,
    })
}

/// Decode a WavePlan from one unpacked Cap'n Proto frame.
///
/// # Errors
///
/// Returns [`WireError`] when the body breaks a decoding rule of the schema.
pub fn decode_wave_plan(bytes: &[u8]) -> Result<WavePlan, WireError> {
    let frame = Frame::open(bytes)?;
    let root = frame.root()?;
    check_version(root)?;
    Ok(WavePlan {
        waves: root.structs(0, "WavePlan.waves", decode_wave)?,
        waits: root.structs(1, "WavePlan.waits", decode_wait)?,
        unscoped: root.ids(3, "WavePlan.unscoped")?,
        cpm: decode_cpm(root.required(2, Kind::Struct, "WavePlan.cpm")?)?,
    })
}

fn put_step(enc: &mut Encoder, s: Slot, step: &MergeStep) -> WireResult<()> {
    enc.words[s.word(0)] = to_u64("MergeStep.position", step.position)?;
    enc.put_id(s.ptr(0), "MergeStep.unit", &step.unit)?;
    enc.put_ids(
        s.ptr(1),
        "MergeStep.after",
        step.after.iter().map(String::as_str),
    )?;
    let builds = step.builds.iter().map(String::as_str);
    enc.put_texts(s.ptr(2), "MergeStep.builds", builds)?;
    let n = step.saves.len();
    for (saved_slot, saved) in enc
        .init_struct_list(s.ptr(3), "MergeStep.saves", SAVED_WORK, n)?
        .zip(&step.saves)
    {
        enc.put_id(saved_slot.ptr(0), "SavedWork.unit", &saved.unit)?;
        let resources = saved.resources.iter().map(String::as_str);
        enc.put_texts(saved_slot.ptr(1), "SavedWork.resources", resources)?;
    }
    enc.put_text(s.ptr(4), "MergeStep.reason", &step.reason)
}

/// Encode a MergeOrderPlan as one unpacked Cap'n Proto frame.
///
/// # Errors
///
/// Returns [`WireError`] when an identifier is not valid or the body exceeds
/// [`MAX_BODY_BYTES`].
pub fn encode_merge_order_plan(plan: &MergeOrderPlan) -> Result<Vec<u8>, WireError> {
    let mut enc = Encoder::new();
    let root = enc.init_struct(0, MERGE_ORDER_PLAN);
    let merged = plan.merged.iter().map(String::as_str);
    enc.put_ids(root.ptr(0), "MergeOrderPlan.merged", merged)?;
    let n = plan.steps.len();
    for (s, step) in enc
        .init_struct_list(root.ptr(1), "MergeOrderPlan.steps", MERGE_STEP, n)?
        .zip(&plan.steps)
    {
        put_step(&mut enc, s, step)?;
    }
    enc.put_id_rows(root.ptr(2), "MergeOrderPlan.cycles", &plan.cycles)?;
    enc.finish()
}

fn decode_saved(saved: Object<'_>) -> WireResult<SavedWork> {
    Ok(SavedWork {
        unit: saved.id(0, "SavedWork.unit")?,
        resources: saved.texts(1, "SavedWork.resources")?,
    })
}

fn decode_step(step: Object<'_>) -> WireResult<MergeStep> {
    Ok(MergeStep {
        position: step.size(0, "MergeStep.position")?,
        unit: step.id(0, "MergeStep.unit")?,
        after: step.ids(1, "MergeStep.after")?,
        builds: step.texts(2, "MergeStep.builds")?,
        saves: step.structs(3, "MergeStep.saves", decode_saved)?,
        reason: step.text(4, "MergeStep.reason")?.to_string(),
    })
}

/// Decode a MergeOrderPlan from one unpacked Cap'n Proto frame.
///
/// # Errors
///
/// Returns [`WireError`] when the body breaks a decoding rule of the schema.
pub fn decode_merge_order_plan(bytes: &[u8]) -> Result<MergeOrderPlan, WireError> {
    let frame = Frame::open(bytes)?;
    let root = frame.root()?;
    Ok(MergeOrderPlan {
        merged: root.ids(0, "MergeOrderPlan.merged")?,
        steps: root.structs(1, "MergeOrderPlan.steps", decode_step)?,
        cycles: root.id_lists(2, "MergeOrderPlan.cycles")?,
    })
}
