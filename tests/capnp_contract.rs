//! Contract tests for the optional Cap'n Proto plan input and wave plan.
//!
//! `tests/fixtures/<Type>[.<case>].hex` and `.segments.hex` are `capnp encode` bodies
//! of the `.txt` file; `scripts/capnp-fixtures.sh` checks and rewrites them.

#![cfg(feature = "capnp")]

use wavesched::cpm::{CpmNode, CpmReport};
use wavesched::fence::Wait;
use wavesched::merge_order::{MergeOrderPlan, MergeStep, SavedWork};
use wavesched::scope::ResourceScope;
use wavesched::wire::{
    decode_merge_order_plan, decode_plan_input, decode_wave_plan, encode_merge_order_plan,
    encode_plan_input, encode_wave_plan, PlanInput, WireError, MAX_BODY_BYTES, NESTING_LIMIT,
    TRAVERSAL_LIMIT_IN_WORDS,
};
use wavesched::{
    plan_waves, LiveHold, PlannedShard, PlannedWave, UnscopedPolicy, WaveConfig, WavePlan, WorkItem,
};

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
}

fn scopes(values: &[&str]) -> Vec<ResourceScope> {
    values.iter().map(|s| ResourceScope::parse(s)).collect()
}

/// The value of `tests/fixtures/PlanInput.txt`.
fn plan_input() -> PlanInput {
    PlanInput {
        items: vec![
            WorkItem {
                id: "core".into(),
                title: "Update core crate".into(),
                project: Some("app".into()),
                parent: None,
                priority: 1,
                weight: 3,
                deps: Vec::new(),
                scopes: scopes(&["crates/core/src/**"]),
                inferred_scopes: false,
            },
            WorkItem {
                id: "cli".into(),
                title: "Wire the CLI".into(),
                project: Some("app".into()),
                parent: Some("core".into()),
                priority: 2,
                weight: 5,
                deps: ids(&["core"]),
                scopes: scopes(&["crates/cli", "target:gpu"]),
                inferred_scopes: true,
            },
        ],
        live_holds: vec![LiveHold {
            id: "docs".into(),
            holder: "seat-2".into(),
            scopes: scopes(&["docs/**"]),
        }],
        config: WaveConfig {
            workers: 2,
            group_subtrees: true,
            unscoped: UnscopedPolicy::ProjectLock,
        },
    }
}

fn shard(items: &[&str], scope_list: &[&str], weight: u64, flags: [bool; 3]) -> PlannedShard {
    PlannedShard {
        index: 0,
        items: ids(items),
        scopes: ids(scope_list),
        weight,
        critical: flags[0],
        has_inferred_scopes: flags[1],
        has_unscoped: flags[2],
    }
}

fn cpm_node(id: &str, weight: u64, es: u64, wave: usize, unblock_count: usize) -> CpmNode {
    CpmNode {
        id: id.into(),
        weight,
        es,
        ef: es + weight,
        ls: es,
        lf: es + weight,
        total_float: 0,
        free_float: 0,
        critical: true,
        wave,
        unblock_count,
    }
}

/// The value of `tests/fixtures/WavePlan.txt`.
fn wave_plan() -> WavePlan {
    let core = shard(&["core"], &["crates/core/src/**"], 3, [true, false, false]);
    let cli = shard(
        &["cli"],
        &["crates/cli", "target:gpu"],
        5,
        [true, true, true],
    );
    WavePlan {
        waves: vec![
            PlannedWave {
                index: 0,
                shards: vec![core],
                total_weight: 3,
                max_shard_weight: 3,
            },
            PlannedWave {
                index: 1,
                shards: vec![cli],
                total_weight: 5,
                max_shard_weight: 5,
            },
        ],
        waits: vec![Wait {
            item: "docs-site".into(),
            holders: ids(&["seat-2"]),
            shared: ids(&["docs/**"]),
        }],
        unscoped: ids(&["notes"]),
        cpm: CpmReport {
            total_work: 8,
            makespan: 8,
            work_span_ratio: 1.0,
            max_parallelism: 1,
            waves: vec![ids(&["core"]), ids(&["cli"])],
            critical_path: ids(&["core", "cli"]),
            nodes: vec![cpm_node("core", 3, 0, 0, 1), cpm_node("cli", 5, 3, 1, 0)],
            redundant_edges: vec![("core".into(), "cli".into())],
            has_cycle: true,
            cycle_nodes: ids(&["loop-a", "loop-b"]),
            time_overflow: false,
        },
    }
}

/// The value of `tests/fixtures/MergeOrderPlan.txt`.
fn merge_order_plan() -> MergeOrderPlan {
    MergeOrderPlan {
        merged: ids(&["core", "cli"]),
        steps: vec![
            MergeStep {
                position: 0,
                unit: "core".into(),
                after: Vec::new(),
                builds: ids(&["crates/core"]),
                saves: vec![SavedWork {
                    unit: "cli".into(),
                    resources: ids(&["crates/core"]),
                }],
                reason: "unblocks cli".into(),
            },
            MergeStep {
                position: 1,
                unit: "cli".into(),
                after: ids(&["core"]),
                builds: ids(&["crates/cli"]),
                saves: Vec::new(),
                reason: "last".into(),
            },
        ],
        cycles: vec![ids(&["loop-a", "loop-b"])],
    }
}

fn plan_input_body() -> Vec<u8> {
    hex(include_str!("fixtures/PlanInput.hex"))
}

fn wave_plan_body() -> Vec<u8> {
    hex(include_str!("fixtures/WavePlan.hex"))
}

fn merge_order_plan_body() -> Vec<u8> {
    hex(include_str!("fixtures/MergeOrderPlan.hex"))
}

fn segmented_bodies() -> [Vec<u8>; 3] {
    [
        hex(include_str!("fixtures/PlanInput.segments.hex")),
        hex(include_str!("fixtures/WavePlan.segments.hex")),
        hex(include_str!("fixtures/MergeOrderPlan.segments.hex")),
    ]
}

#[derive(Debug, PartialEq)]
enum Message {
    Input(PlanInput),
    Plan(WavePlan),
    Merge(MergeOrderPlan),
}

type Decode = fn(&[u8]) -> Result<Message, WireError>;

/// The one-segment fixture body of each message, with its decoder.
fn bodies() -> [(Vec<u8>, Decode); 3] {
    [
        (plan_input_body(), |body| {
            decode_plan_input(body).map(Message::Input)
        }),
        (wave_plan_body(), |body| {
            decode_wave_plan(body).map(Message::Plan)
        }),
        (merge_order_plan_body(), |body| {
            decode_merge_order_plan(body).map(Message::Merge)
        }),
    ]
}

/// Splits a frame into the words of each segment.
fn segments(body: &[u8]) -> Vec<Vec<u64>> {
    let u32_at = |at: usize| u32::from_le_bytes(body[at..at + 4].try_into().unwrap()) as usize;
    let count = u32_at(0) + 1;
    let mut offset = (4 + 4 * count).div_ceil(8) * 8;
    (0..count)
        .map(|i| {
            let words = u32_at(4 + 4 * i);
            let segment = body[offset..offset + words * 8]
                .chunks_exact(8)
                .map(|w| u64::from_le_bytes(w.try_into().unwrap()))
                .collect();
            offset += words * 8;
            segment
        })
        .collect()
}

/// Joins segment words into a frame.
fn frame(segments: &[Vec<u64>]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(segments.len() as u32 - 1).to_le_bytes());
    for segment in segments {
        body.extend_from_slice(&(segment.len() as u32).to_le_bytes());
    }
    if body.len() % 8 != 0 {
        body.extend_from_slice(&[0; 4]);
    }
    for word in segments.iter().flatten() {
        body.extend_from_slice(&word.to_le_bytes());
    }
    body
}

/// Words of the only segment of `body`.
fn words(body: &[u8]) -> Vec<u64> {
    let mut parts = segments(body);
    assert_eq!(parts.len(), 1);
    parts.remove(0)
}

fn word(body: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(body[8 + at * 8..16 + at * 8].try_into().unwrap())
}

fn set_word(body: &mut [u8], at: usize, value: u64) {
    body[8 + at * 8..16 + at * 8].copy_from_slice(&value.to_le_bytes());
}

/// Word that the near pointer at `at` of a single-segment body points to.
fn target(body: &[u8], at: usize) -> usize {
    let offset = i64::from((word(body, at) as u32 as i32) >> 2);
    (at as i64 + 1 + offset) as usize
}

/// Index of the word that the near pointer at word `at` of `words` names.
fn word_target(words: &[u64], at: usize) -> usize {
    (at as i64 + 1 + i64::from(words[at] as i32 >> 2)) as usize
}

/// Byte of a single-segment body where the Text of the pointer at `at` starts.
fn text_byte(body: &[u8], at: usize) -> usize {
    8 + target(body, at) * 8
}

fn struct_ptr(at: usize, target: usize, data: u64, ptrs: u64) -> u64 {
    (((target as i64 - at as i64 - 1) as u64 & 0x3fff_ffff) << 2) | (data << 32) | (ptrs << 48)
}

fn list_ptr(at: usize, target: usize, elem: u64, count: u64) -> u64 {
    1 | (((target as i64 - at as i64 - 1) as u64 & 0x3fff_ffff) << 2) | (elem << 32) | (count << 35)
}

/// A list pointer whose list starts at the next word.
fn next_list(elem: u64, count: u64) -> u64 {
    list_ptr(0, 1, elem, count)
}

/// Adds the index of every pointer that is not null, from word `at` down.
fn pointers(words: &[u64], at: usize, found: &mut Vec<usize>) {
    let pointer = words[at];
    if pointer == 0 {
        return;
    }
    found.push(at);
    let target = word_target(words, at);
    let size = |word: u64| ((word >> 32 & 0xffff) as usize, (word >> 48) as usize);
    let (first, len, (data, count)) = match (pointer & 3, pointer >> 32 & 7) {
        (0, _) => (target, 1, size(pointer)),
        (1, 6) => (target, (pointer >> 35) as usize, (0, 1)),
        (1, 7) => (
            target + 1,
            words[target] as u32 as usize >> 2,
            size(words[target]),
        ),
        _ => return,
    };
    for element in 0..len {
        for index in 0..count {
            let next = first + element * (data + count) + data + index;
            pointers(words, next, found);
        }
    }
}

/// `body` with the first text `from` replaced by `to`, which has the same length.
fn with_text(body: &[u8], from: &str, to: &str) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let from = [from.as_bytes(), &[0]].concat();
    let at = body.windows(from.len()).position(|w| w == from).unwrap();
    let mut body = body.to_vec();
    body[at..at + to.len()].copy_from_slice(to.as_bytes());
    body
}

/// `body` with its root pointer in a segment of its own and every pointer
/// written as a far pointer.
fn with_far_pointers(body: &[u8], double: bool) -> Vec<u8> {
    let mut content = words(body);
    let mut places = Vec::new();
    pointers(&content, 0, &mut places);
    let mut pads = Vec::new();
    for at in places {
        let target = word_target(&content, at);
        let tag = content[at] & !0xffff_fffc;
        if double {
            content[at] = 6 | (pads.len() as u64) << 3 | 2 << 32;
            pads.extend([2 | (target as u64) << 3 | 1 << 32, tag]);
        } else {
            let pad = content.len() + pads.len();
            content[at] = 2 | (pad as u64) << 3 | 1 << 32;
            let offset = target as i32 - pad as i32 - 1;
            pads.push(tag | u64::from((offset << 2) as u32));
        }
    }
    let root = vec![content[0]];
    if double {
        return frame(&[root, content, pads]);
    }
    content.extend(pads);
    frame(&[root, content])
}

/// The PlanInput fixture body with one more root pointer, as a later schema
/// can add, followed by the words of `content`.
fn with_later_field(pointer: u64, content: &[u64]) -> Vec<u8> {
    let mut all = words(&plan_input_body());
    // The root moves from word 1 to the end and points back at its fields.
    let moved = all.len() as u64 - 1;
    let mut root = all[1..5].to_vec();
    for field in &mut root[1..] {
        *field = *field & !0xffff_ffff | u64::from((*field as u32).wrapping_sub(4 * moved as u32));
    }
    all[0] = moved << 2 | 1 << 32 | 4 << 48;
    all.extend(root);
    all.push(pointer);
    all.extend(content);
    frame(&[all])
}

/// Moves the root of a single-segment body behind a single-far pointer, so the
/// segment of the body becomes segment 1.
fn root_via_far(body: &[u8]) -> Vec<u8> {
    let mut parts = segments(body);
    parts.insert(0, vec![2 | (1 << 32)]);
    frame(&parts)
}

/// Copies the pointer-free object of the near pointer at word `at` of segment
/// `seg` into a new segment after a landing pad, and points at it with a
/// single-far pointer.
fn via_far(body: &[u8], seg: usize, at: usize, words: usize) -> Vec<u8> {
    let mut parts = segments(body);
    let near = parts[seg][at];
    let start = (at as i64 + 1 + i64::from((near as u32 as i32) >> 2)) as usize;
    let mut moved = vec![near & !0xffff_fffc];
    moved.extend_from_slice(&parts[seg][start..start + words]);
    parts[seg][at] = 2 | ((parts.len() as u64) << 32);
    parts.push(moved);
    frame(&parts)
}

/// Points at the object of the near pointer at word `at` of segment `seg` with
/// a double-far pointer whose landing pad sits in a new segment.
fn via_double_far(body: &[u8], seg: usize, at: usize) -> Vec<u8> {
    let mut parts = segments(body);
    let near = parts[seg][at];
    let start = (at as i64 + 1 + i64::from((near as u32 as i32) >> 2)) as u64;
    parts[seg][at] = 2 | 4 | ((parts.len() as u64) << 32);
    parts.push(vec![
        2 | (start << 3) | ((seg as u64) << 32),
        near & !0xffff_fffc,
    ]);
    frame(&parts)
}

#[test]
fn encoder_writes_the_capnp_encode_bodies() {
    assert_eq!(encode_plan_input(&plan_input()).unwrap(), plan_input_body());
    assert_eq!(encode_wave_plan(&wave_plan()).unwrap(), wave_plan_body());
    let merge = encode_merge_order_plan(&merge_order_plan()).unwrap();
    assert_eq!(merge, merge_order_plan_body());
}

#[test]
fn capnp_encode_bodies_decode_to_the_fixtures() {
    let [plan, wave, merge] = segmented_bodies();
    assert!(segments(&plan).len() > 1 && segments(&wave).len() > 1);
    for body in [plan_input_body(), plan] {
        assert_eq!(decode_plan_input(&body).unwrap(), plan_input());
    }
    for body in [wave_plan_body(), wave] {
        assert_eq!(decode_wave_plan(&body).unwrap(), wave_plan());
    }
    for body in [merge_order_plan_body(), merge] {
        assert_eq!(decode_merge_order_plan(&body).unwrap(), merge_order_plan());
    }
}

/// `WavePlan.distinct.txt` gives every number its own value and flips the flags of
/// `WavePlan.txt`, so two fields that trade places or a constant flag fail here.
#[test]
fn every_wave_plan_scalar_keeps_its_place() {
    let plan = WavePlan {
        waves: vec![PlannedWave {
            index: 11,
            shards: vec![PlannedShard {
                index: 12,
                ..shard(&["core"], &["crates/core"], 13, [false, true, false])
            }],
            total_weight: 14,
            max_shard_weight: 15,
        }],
        waits: Vec::new(),
        unscoped: Vec::new(),
        cpm: CpmReport {
            total_work: 16,
            makespan: 17,
            work_span_ratio: 2.5,
            max_parallelism: 18,
            waves: vec![ids(&["core"])],
            critical_path: ids(&["core"]),
            nodes: vec![CpmNode {
                id: "core".into(),
                weight: 19,
                es: 20,
                ef: 21,
                ls: 22,
                lf: 23,
                total_float: 24,
                free_float: 25,
                critical: false,
                wave: 26,
                unblock_count: 27,
            }],
            redundant_edges: Vec::new(),
            has_cycle: false,
            cycle_nodes: Vec::new(),
            time_overflow: true,
        },
    };
    let body = hex(include_str!("fixtures/WavePlan.distinct.hex"));
    assert_eq!(encode_wave_plan(&plan).unwrap(), body);
    let segmented = hex(include_str!("fixtures/WavePlan.distinct.segments.hex"));
    for body in [body, segmented] {
        assert_eq!(decode_wave_plan(&body).unwrap(), plan);
    }
}

#[test]
fn planner_output_round_trips() {
    let input = plan_input();
    let plan = plan_waves(&input.items, &input.live_holds, &input.config);
    assert_eq!(
        decode_wave_plan(&encode_wave_plan(&plan).unwrap()).unwrap(),
        plan
    );
    let empty = plan_waves(&[], &[], &WaveConfig::default());
    assert_eq!(
        decode_wave_plan(&encode_wave_plan(&empty).unwrap()).unwrap(),
        empty
    );
    let none = MergeOrderPlan {
        merged: Vec::new(),
        steps: Vec::new(),
        cycles: Vec::new(),
    };
    let body = encode_merge_order_plan(&none).unwrap();
    assert_eq!(decode_merge_order_plan(&body).unwrap(), none);
}

#[test]
fn field_extremes_round_trip_under_every_unscoped_policy() {
    for policy in [
        UnscopedPolicy::Warn,
        UnscopedPolicy::Serialize,
        UnscopedPolicy::ProjectLock,
    ] {
        let mut input = plan_input();
        input.config.unscoped = policy;
        input.config.group_subtrees = false;
        input.config.workers = usize::MAX;
        input.items[0].priority = u8::MAX;
        input.items[0].weight = u64::MAX;
        input.items[1].priority = 0;
        input.items[1].weight = 0;
        let body = encode_plan_input(&input).unwrap();
        assert_eq!(decode_plan_input(&body).unwrap(), input);
    }
}

#[test]
fn optional_text_keeps_none_and_empty_apart() {
    let mut input = plan_input();
    input.items[0].project = None;
    input.items[0].parent = Some(String::new());
    input.items[1].title = " Wire\tthe CLI ".into();
    let body = encode_plan_input(&input).unwrap();
    assert_eq!(decode_plan_input(&body).unwrap(), input);
}

#[test]
fn scope_strings_are_read_with_parse() {
    let body = plan_input_body();
    for scope in [" docs/*", "docs/*\t", "docs\\**", "./docs*", "do\u{1}s/**"] {
        let decoded = decode_plan_input(&with_text(&body, "docs/**", scope)).unwrap();
        assert_eq!(decoded.live_holds[0].scopes, scopes(&[scope]), "{scope:?}");
    }
    let mut input = plan_input();
    input.items[1].scopes = scopes(&["crates/\u{1}cli"]);
    let body = encode_plan_input(&input).unwrap();
    assert_eq!(decode_plan_input(&body).unwrap(), input);
}

#[test]
fn merge_order_scope_strings_keep_interior_control_characters() {
    let mut plan = merge_order_plan();
    plan.steps[0].builds = ids(&["crates/\u{1}cli"]);
    plan.steps[0].saves[0].resources = ids(&["crates/\u{1}cli"]);
    let body = encode_merge_order_plan(&plan).unwrap();
    assert_eq!(decode_merge_order_plan(&body).unwrap(), plan);
}

/// Locks the text fields the other contract tests leave as identifiers.
///
/// `WavePlan.kept-text.hex` is `capnp encode` of the wave fixture after the
/// first shard's scopes and the wait's shared text become a non-identifier.
/// That body fails if `PlannedShard.scopes` or `Wait.shared` goes back to
/// `put_ids` or `ids`. The live-hold half fails if `LiveHold.scopes` goes
/// back to `put_ids`.
#[test]
fn shard_wait_and_live_hold_text_is_not_an_identifier() {
    let any = " ./crates/\u{1}cli ";
    let mut plan = wave_plan();
    plan.waves[0].shards[0].scopes = ids(&[any]);
    plan.waits[0].shared = ids(&[any]);
    let body = encode_wave_plan(&plan).unwrap();
    assert_eq!(body, hex(include_str!("fixtures/WavePlan.kept-text.hex")));
    assert_eq!(decode_wave_plan(&body).unwrap(), plan);

    let mut input = plan_input();
    input.live_holds[0].scopes = scopes(&["crates/\u{1}cli"]);
    let body = encode_plan_input(&input).unwrap();
    assert_eq!(decode_plan_input(&body).unwrap(), input);
}

#[test]
fn far_double_far_and_backward_pointers_decode() {
    let body = plan_input_body();
    let root = target(&body, 0);
    let item = target(&body, root + 1) + 1;
    let title = item + 3;
    let title_words = (word(&body, title) >> 35).div_ceil(8) as usize;
    let mut moved = root_via_far(&body);
    moved = via_far(&moved, 1, root + 3, 2);
    moved = via_far(&moved, 1, title, title_words);
    moved = via_double_far(&moved, 1, root + 1);
    moved = via_double_far(&moved, 1, root + 2);
    moved = via_double_far(&moved, 1, item + 2);
    assert_eq!(segments(&moved).len(), 7);
    assert_eq!(decode_plan_input(&moved).unwrap(), plan_input());
    let root_double_far = via_double_far(&body, 0, 0);
    assert_eq!(decode_plan_input(&root_double_far).unwrap(), plan_input());

    // The first item has no deps, so its deps list takes no words, and the
    // double-far pointer to it still needs a segment that exists.
    let deps = item + 6;
    let mut parts = segments(&via_double_far(&body, 0, deps));
    assert_eq!(decode_plan_input(&frame(&parts)).unwrap(), plan_input());
    parts.last_mut().unwrap()[0] = 2 | 9 << 32;
    assert!(matches!(
        decode_plan_input(&frame(&parts)),
        Err(WireError::Malformed(_))
    ));

    // A single-far landing pad that is itself a far pointer is refused, as in the C++ reader.
    let mut chain = segments(&root_via_far(&body));
    chain[0][0] = 2 | (2 << 32);
    chain.push(vec![2 | (1 << 32)]);
    assert!(matches!(
        decode_plan_input(&frame(&chain)),
        Err(WireError::Malformed(_))
    ));

    // The config struct sits before the root, so its pointer has a negative offset.
    let mut words = vec![0u64; 9];
    words[0] = struct_ptr(0, 3, 1, 3);
    words[1] = 4;
    words[2] = 1 | (2 << 16);
    words[3] = 1;
    words[4] = list_ptr(4, 7, 7, 0);
    words[5] = list_ptr(5, 8, 7, 0);
    words[6] = struct_ptr(6, 1, 2, 0);
    words[7] = 2 << 32 | 6 << 48;
    words[8] = 3 << 48;
    let decoded = decode_plan_input(&frame(&[words])).unwrap();
    let config = WaveConfig {
        workers: 4,
        group_subtrees: true,
        unscoped: UnscopedPolicy::Serialize,
    };
    assert_eq!(decoded.config, config);
    assert!(decoded.items.is_empty() && decoded.live_holds.is_empty());
}

#[test]
fn far_pointers_decode() {
    for (body, decode) in bodies() {
        for double in [false, true] {
            let far = with_far_pointers(&body, double);
            assert_eq!(decode(&far).unwrap(), decode(&body).unwrap());
        }
    }
}

#[test]
fn every_truncated_frame_is_refused() {
    for ((body, decode), segmented) in bodies().into_iter().zip(segmented_bodies()) {
        for body in [with_far_pointers(&body, true), segmented, body] {
            for cut in 0..body.len() {
                let result = decode(&body[..cut]);
                assert!(
                    matches!(result, Err(WireError::Malformed(_))),
                    "cut at {cut}: {result:?}"
                );
            }
        }
    }
}

#[test]
fn trailing_bytes_are_refused() {
    for ((body, decode), segmented) in bodies().into_iter().zip(segmented_bodies()) {
        for body in [segmented, body] {
            for tail in [&[0][..], &[0; 8], &body] {
                let longer = [&body, tail].concat();
                assert_eq!(decode(&longer), Err(WireError::TrailingBytes));
            }
        }
    }
}

#[test]
fn a_flipped_bit_never_panics() {
    for (body, decode) in bodies() {
        for mut body in [with_far_pointers(&body, true), body] {
            for bit in 0..body.len() * 8 {
                body[bit / 8] ^= 1 << (bit % 8);
                let _ = decode(&body);
                body[bit / 8] ^= 1 << (bit % 8);
            }
        }
    }
}

#[test]
fn body_ceiling_is_checked_before_decoding() {
    let over = vec![0u8; MAX_BODY_BYTES + 8];
    let refused = WireError::TooLarge {
        len: MAX_BODY_BYTES + 8,
        limit: MAX_BODY_BYTES,
    };
    assert_eq!(decode_plan_input(&over), Err(refused.clone()));
    assert_eq!(decode_wave_plan(&over), Err(refused.clone()));
    assert_eq!(decode_merge_order_plan(&over), Err(refused.clone()));

    // A title that brings the body to exactly the ceiling decodes; one more word does not.
    let mut input = plan_input();
    let base = encode_plan_input(&input).unwrap().len();
    let pad = (MAX_BODY_BYTES - base) / 8 * 8;
    input.items[0].title.push_str(&"t".repeat(pad));
    let body = encode_plan_input(&input).unwrap();
    assert_eq!(body.len(), MAX_BODY_BYTES);
    assert_eq!(decode_plan_input(&body).unwrap(), input);
    input.items[0].title.push_str("tttttttt");
    assert_eq!(encode_plan_input(&input), Err(refused));
}

#[test]
fn traversal_limit_is_enforced() {
    // Each element without a size is charged as a word.
    let voids = |count: usize| with_later_field(next_list(0, count as u64), &[]);
    let structs = |count: usize| with_later_field(next_list(7, 0), &[(count as u64) << 2]);
    // The later field adds a word to the root, and the struct list has a tag.
    let used = words(&plan_input_body()).len() + 1;
    let mut places = Vec::new();
    pointers(&words(&voids(1)), 0, &mut places);
    assert_reads_up_to(TRAVERSAL_LIMIT_IN_WORDS - used, voids);
    assert_reads_up_to(TRAVERSAL_LIMIT_IN_WORDS - used - 1, structs);
    // A landing pad is one word, or two words for a double far pointer.
    for (double, pad) in [(false, 1), (true, 2)] {
        let most = TRAVERSAL_LIMIT_IN_WORDS - used - pad * places.len();
        assert_reads_up_to(most, |count| with_far_pointers(&voids(count), double));
    }
}

fn assert_reads_up_to(most: usize, body: impl Fn(usize) -> Vec<u8>) {
    assert_eq!(decode_plan_input(&body(most)).unwrap(), plan_input());
    assert_eq!(
        decode_plan_input(&body(most + 1)),
        Err(WireError::TraversalLimit)
    );
}

#[test]
fn many_pointers_to_one_text_reach_the_traversal_limit() {
    let mut plan = merge_order_plan();
    plan.merged = vec![String::new(); 1_024];
    plan.merged[0] = "m".repeat(8_191);
    let mut words = words(&encode_merge_order_plan(&plan).unwrap());
    // The list follows the root pointer and the three root fields, and the
    // first text follows the list.
    let text = 4 + plan.merged.len();
    for (at, pointer) in words[..text].iter_mut().enumerate().skip(4) {
        *pointer = list_ptr(at, text, 2, 8_192);
    }
    assert_eq!(
        decode_merge_order_plan(&frame(&[words])),
        Err(WireError::TraversalLimit)
    );
}

#[test]
fn nesting_limit_is_enforced() {
    // Each struct has one pointer, which leads to the word after it.
    let structs = |count| vec![1 << 48; count];
    let list = next_list(7, 1);
    let tag = 1 << 2 | 1 << 48;
    let empty_list = next_list(7, 0);
    for (deepest, pointers) in [
        (vec![0], structs(NESTING_LIMIT - 1)),
        // A struct in a list is one level below the list.
        (
            vec![0],
            [vec![list, tag], structs(NESTING_LIMIT - 3)].concat(),
        ),
        (vec![empty_list, 0], structs(NESTING_LIMIT - 2)),
    ] {
        let at_limit = [pointers, deepest].concat();
        let body = with_later_field(at_limit[0], &at_limit[1..]);
        assert_eq!(decode_plan_input(&body).unwrap(), plan_input());
        let body = with_later_field(1 << 48, &at_limit);
        assert_eq!(decode_plan_input(&body), Err(WireError::NestingLimit));
    }
    // A pointer to a struct whose only field is that same pointer.
    assert_eq!(
        decode_plan_input(&with_later_field(1 << 48 | 0xffff_fffc, &[])),
        Err(WireError::NestingLimit)
    );
}

#[test]
fn a_field_of_a_later_schema_is_ignored() {
    let text = u64::from_le_bytes(*b"later\0\0\0");
    let body = with_later_field(next_list(2, 6), &[text]);
    assert_eq!(decode_plan_input(&body).unwrap(), plan_input());
}

#[test]
fn a_malformed_struct_list_is_refused() {
    let tag = |kind: u64, count: u64| kind | count << 2 | 1 << 32;
    let list = |words, content: &[u64]| with_later_field(next_list(7, words), content);
    let valid = list(2, &[tag(0, 2), 0, 0]);
    assert_eq!(decode_plan_input(&valid).unwrap(), plan_input());
    for body in [
        // The tag is a list pointer.
        list(2, &[tag(1, 2), 0, 0]),
        // The tag counts more structs than the list has words.
        list(2, &[tag(0, 3), 0, 0]),
        // The last word is outside the segment.
        list(2, &[tag(0, 1), 0]),
    ] {
        assert!(matches!(
            decode_plan_input(&body),
            Err(WireError::Malformed(_))
        ));
    }
}

#[test]
fn an_unaligned_buffer_decodes() {
    let body = plan_input_body();
    for skew in 1..8 {
        let mut padded = vec![0xffu8; skew];
        padded.extend_from_slice(&body);
        assert_eq!(decode_plan_input(&padded[skew..]).unwrap(), plan_input());
    }
}

#[test]
fn malformed_binary_is_refused() {
    let json = br#"{"schemaVersion": 1, "items": [], "liveHolds": []}"#;
    for (_, decode) in bodies() {
        assert!(matches!(decode(json), Err(WireError::Malformed(_))));
    }
    assert!(decode_plan_input(&[0xff; 16]).is_err());
    assert!(decode_wave_plan(b"not a frame").is_err());

    let body = plan_input_body();
    let root = target(&body, 0);
    let patched = |at: usize, value: u64| {
        let mut bad = body.clone();
        set_word(&mut bad, at, value);
        decode_plan_input(&bad)
    };
    let malformed = |result: Result<PlanInput, WireError>| {
        assert!(matches!(result, Err(WireError::Malformed(_))), "{result:?}");
    };
    malformed(patched(root + 3, 3));
    malformed(patched(root + 3, struct_ptr(root + 3, 10_000, 2, 0)));
    malformed(patched(root + 3, 2 | (9 << 32)));
    malformed(patched(root + 1, struct_ptr(root + 1, 0, 1, 0)));

    let item = target(&body, root + 1) + 1;
    let id = target(&body, item + 2);
    malformed(patched(id, 0xffff_ffff_ffff_ffff));
    let mut bad = body.clone();
    bad[text_byte(&body, item + 2)] = 0xff;
    malformed(decode_plan_input(&bad));
}

#[test]
fn a_text_without_a_final_nul_or_with_invalid_utf8_is_refused() {
    let body = plan_input_body();
    let at = body.windows(5).position(|w| w == b"core\0").unwrap();
    for (offset, byte) in [(4, b'x'), (0, 0xff)] {
        let mut body = body.clone();
        body[at + offset] = byte;
        assert!(matches!(
            decode_plan_input(&body),
            Err(WireError::Malformed(_))
        ));
    }
}

#[test]
fn segment_count_follows_the_reference_readers() {
    let base = segments(&plan_input_body());
    let mut parts = base.clone();
    parts.resize(511, Vec::new());
    assert_eq!(decode_plan_input(&frame(&parts)).unwrap(), plan_input());
    parts.push(Vec::new());
    assert!(matches!(
        decode_plan_input(&frame(&parts)),
        Err(WireError::Malformed(_))
    ));
}

#[test]
fn schema_version_zero_and_unknown_are_refused() {
    for version in [0u16, 2, u16::MAX] {
        let mut body = plan_input_body();
        let root = target(&body, 0);
        set_word(&mut body, root, u64::from(version));
        assert_eq!(
            decode_plan_input(&body),
            Err(WireError::SchemaVersion(version))
        );
        let mut body = wave_plan_body();
        let root = target(&body, 0);
        set_word(&mut body, root, u64::from(version));
        assert_eq!(
            decode_wave_plan(&body),
            Err(WireError::SchemaVersion(version))
        );
    }
}

#[test]
fn a_shorter_struct_reads_as_unset_fields() {
    let empty_root = frame(&[vec![0xffff_fffc]]);
    assert_eq!(
        decode_plan_input(&empty_root),
        Err(WireError::SchemaVersion(0))
    );
    assert_eq!(
        decode_merge_order_plan(&empty_root),
        Err(WireError::Omitted("MergeOrderPlan.merged".into()))
    );
    let version_only = frame(&[vec![1 << 32, 1]]);
    assert_eq!(
        decode_plan_input(&version_only),
        Err(WireError::Omitted("PlanInput.items".into()))
    );
}

#[test]
fn every_omitted_required_pointer_is_refused() {
    let mut fields = Vec::new();
    let mut accepted = 0;
    for (body, decode) in bodies() {
        let mut places = Vec::new();
        pointers(&words(&body), 0, &mut places);
        for at in places {
            let mut words = words(&body);
            words[at] = 0;
            match decode(&frame(&[words])) {
                Err(WireError::Omitted(field)) if fields.contains(&field) => {}
                Err(WireError::Omitted(field)) => fields.push(field),
                result => {
                    assert!(result.is_ok(), "{result:?}");
                    accepted += 1;
                }
            }
        }
    }
    // Two projects and one parent.
    assert_eq!(accepted, 3);
    assert_eq!(
        fields,
        [
            "root",
            "PlanInput.items",
            "WorkItem.id",
            "WorkItem.title",
            "WorkItem.deps",
            "WorkItem.scopes",
            "PlanInput.liveHolds",
            "LiveHold.id",
            "LiveHold.holder",
            "LiveHold.scopes",
            "PlanInput.config",
            "WavePlan.waves",
            "PlannedWave.shards",
            "PlannedShard.items",
            "PlannedShard.scopes",
            "WavePlan.waits",
            "Wait.item",
            "Wait.holders",
            "Wait.shared",
            "WavePlan.cpm",
            "CpmReport.waves",
            "CpmReport.criticalPath",
            "CpmReport.nodes",
            "CpmNode.id",
            "CpmReport.redundantEdges",
            "EdgePair.from",
            "EdgePair.to",
            "CpmReport.cycleNodes",
            "WavePlan.unscoped",
            "MergeOrderPlan.merged",
            "MergeOrderPlan.steps",
            "MergeStep.unit",
            "MergeStep.after",
            "MergeStep.builds",
            "MergeStep.saves",
            "SavedWork.unit",
            "SavedWork.resources",
            "MergeStep.reason",
            "MergeOrderPlan.cycles",
        ]
    );
}

#[test]
fn unset_and_unknown_unscoped_policies_are_refused() {
    for code in [0u64, 4] {
        let mut body = plan_input_body();
        let root = target(&body, 0);
        let config = target(&body, root + 3);
        set_word(&mut body, config + 1, 1 | (code << 16));
        let refused = Err(WireError::UnsetEnum("WaveConfig.unscoped".into()));
        assert_eq!(decode_plan_input(&body), refused);
    }
}

#[test]
fn identifiers_with_whitespace_or_control_characters_are_refused() {
    for bad in [
        " core",
        "core ",
        "\u{a0}core",
        "co\u{7}re",
        "co\0re",
        "co\u{85}re",
    ] {
        let mut input = plan_input();
        input.items[0].id = bad.into();
        let refused = Err(WireError::Identifier("WorkItem.id".into()));
        assert_eq!(encode_plan_input(&input), refused);
    }
    let mut input = plan_input();
    input.live_holds[0].holder = "seat-2\n".into();
    let refused = Err(WireError::Identifier("LiveHold.holder".into()));
    assert_eq!(encode_plan_input(&input), refused);

    let body = plan_input_body();
    let root = target(&body, 0);
    let item = target(&body, root + 1) + 1;
    let id = text_byte(&body, item + 2);
    for (at, byte) in [(id, b' '), (id + 3, b'\t'), (id + 1, 0x1b), (id + 1, 0)] {
        let mut bad = body.clone();
        bad[at] = byte;
        let refused = Err(WireError::Identifier("WorkItem.id".into()));
        assert_eq!(decode_plan_input(&bad), refused);
    }
}

#[test]
fn a_title_and_a_reason_can_be_any_text() {
    let any = " a\0b\n".to_string();
    let mut input = plan_input();
    input.items[0].title = any.clone();
    let body = encode_plan_input(&input).unwrap();
    assert_eq!(decode_plan_input(&body).unwrap(), input);
    let mut merge = merge_order_plan();
    merge.steps[0].reason = any;
    let body = encode_merge_order_plan(&merge).unwrap();
    assert_eq!(decode_merge_order_plan(&body).unwrap(), merge);
}

#[test]
fn an_error_names_the_field() {
    let error = WireError::Omitted("PlanInput.config".into()).to_string();
    assert_eq!(error, "required capnp field PlanInput.config is omitted");
}

#[test]
fn schema_declares_the_contract_with_consecutive_ordinals() {
    let schema = include_str!("../schema/wavesched.capnp");
    assert!(schema.starts_with("@0xa0661d6051a0d130;"));
    let mut names = Vec::new();
    let mut ordinals = Vec::new();
    for line in schema
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
    {
        let head: Vec<&str> = line.split_whitespace().collect();
        if let ["struct" | "enum", name, "{"] = head[..] {
            names.push(name);
            ordinals.clear();
        } else if line == "}" {
            let expected: Vec<u32> = (0..ordinals.len() as u32).collect();
            assert_eq!(ordinals, expected, "{}", names.last().unwrap());
        } else if let (false, Some(ordinal)) = (names.is_empty(), line.split('@').nth(1)) {
            let digits: String = ordinal.chars().take_while(char::is_ascii_digit).collect();
            ordinals.push(digits.parse::<u32>().unwrap());
        }
    }
    names.sort_unstable();
    let mut contract = [
        "PlanInput",
        "WavePlan",
        "WorkItem",
        "LiveHold",
        "WaveUnscoped",
        "WaveConfig",
        "PlannedWave",
        "PlannedShard",
        "Wait",
        "CpmReport",
        "CpmNode",
        "EdgePair",
        "MergeOrderPlan",
        "MergeStep",
        "SavedWork",
    ];
    contract.sort_unstable();
    assert_eq!(names, contract);
}
