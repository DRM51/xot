//! The random hash states that a parse makes. ahash's `RandomState::new()`
//! takes a seed from a process-wide source, and the iteration order of a
//! hash map depends on it, so a parse that makes one state more or less
//! changes the order of every hash map made after it in the process. A
//! source that counts the seeds it gives shows how many a parse makes: the
//! same for every document, however many attributes or declarations a start
//! tag has, and the same with whitespace stripping as without. A copy with
//! stripping makes none.
//!
//! The source can be set once per process, so this file has one test.

use std::sync::atomic::{AtomicUsize, Ordering};

use xot::{ParseOptions, WhitespaceStripping, Xot};

static STATES: AtomicUsize = AtomicUsize::new(0);

struct Counter;

impl ahash::random_state::RandomSource for Counter {
    fn gen_hasher_seed(&self) -> usize {
        STATES.fetch_add(1, Ordering::SeqCst) + 1
    }
}

struct All;

impl WhitespaceStripping for All {
    fn strips(&self, _namespace: &str, _local_name: &str) -> bool {
        true
    }
}

fn states_of(f: impl FnOnce()) -> usize {
    let before = STATES.load(Ordering::SeqCst);
    f();
    STATES.load(Ordering::SeqCst) - before
}

#[test]
fn a_parse_makes_the_same_hash_states_for_every_start_tag() {
    ahash::random_state::set_random_source(Counter).unwrap();
    let many_attributes: String = (0..40).map(|i| format!(" a{}=\"v\"", i)).collect();
    let many_declarations: String = (0..40)
        .map(|i| format!(" xmlns:p{}=\"urn:example:{}\"", i, i))
        .collect();
    let documents = [
        "<r><a x='1'/>text<b/></r>".to_string(),
        "<r>\n  <a xml:space='preserve'> </a>\n  <b> x </b>\n</r>".to_string(),
        format!("<r{}/>", many_attributes),
        format!("<r{}><p0:a p1:b='v'/></r>", many_declarations),
    ];
    let mut xot = Xot::new();
    let mut counts = Vec::new();
    for document in &documents {
        for compact in [false, true] {
            let options = ParseOptions::new().compact(compact);
            counts.push(states_of(|| {
                xot.parse_with_options(document, options).unwrap();
            }));
            counts.push(states_of(|| {
                xot.parse_with_stripping(document, options, &All).unwrap();
            }));
        }
    }
    let mut copies = Vec::new();
    for document in &documents {
        for compact in [false, true] {
            let options = ParseOptions::new().compact(compact);
            let source = xot.parse_with_options(document, options).unwrap();
            for target in [false, true] {
                let options = ParseOptions::new().compact(target);
                copies.push(states_of(|| {
                    xot.copy_with_stripping(source, options, &All).unwrap();
                }));
            }
        }
    }
    assert!(
        copies.iter().all(|&count| count == 0),
        "hash states per copy: {:?}",
        copies
    );
    eprintln!("hash states per parse: {:?}", counts);
    assert!(counts[0] > 0, "the counter sees no hash state");
    assert!(
        counts.iter().all(|&count| count == counts[0]),
        "hash states per parse: {:?}",
        counts
    );
}
