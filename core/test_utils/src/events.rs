//! Assertions over the events a test invocation published.

use soroban_sdk::{testutils::Events, Address, Env, Symbol, TryFromVal, Val};

/// Stateless event assertions, filtered by publishing contract and topic.
pub struct EventAssertions;

impl EventAssertions {
    /// Number of events published by `contract` carrying `topic` (the
    /// snake_case `#[contractevent]` name is the first topic) among their
    /// topics.
    pub fn count(env: &Env, contract: &Address, topic: &str) -> u32 {
        let wanted = Symbol::new(env, topic);
        let mut count = 0;
        for (source, topics, _data) in env.events().all().iter() {
            if source != *contract {
                continue;
            }
            let matches = topics.iter().any(|topic_val| {
                Symbol::try_from_val(env, &topic_val)
                    .is_ok_and(|symbol| symbol == wanted)
            });
            if matches {
                count += 1;
            }
        }
        count
    }

    /// Total number of events published by `contract`, any topic.
    pub fn count_all(env: &Env, contract: &Address) -> u32 {
        env.events()
            .all()
            .iter()
            .filter(|(source, _topics, _data)| source == contract)
            .count() as u32
    }

    /// Data payload of the most recent `topic` event from `contract`.
    pub fn last_data(env: &Env, contract: &Address, topic: &str) -> Option<Val> {
        let wanted = Symbol::new(env, topic);
        let mut found = None;
        for (source, topics, data) in env.events().all().iter() {
            if source != *contract {
                continue;
            }
            let matches = topics.iter().any(|topic_val| {
                Symbol::try_from_val(env, &topic_val)
                    .is_ok_and(|symbol| symbol == wanted)
            });
            if matches {
                found = Some(data);
            }
        }
        found
    }

    /// Asserts at least one `topic` event was published by `contract`.
    pub fn assert_event(env: &Env, contract: &Address, topic: &str) {
        assert!(
            Self::count(env, contract, topic) > 0,
            "expected a {topic} event from {contract:?}"
        );
    }

    /// Asserts exactly `expected` `topic` events were published by `contract`.
    pub fn assert_event_count(env: &Env, contract: &Address, topic: &str, expected: u32) {
        assert_eq!(
            Self::count(env, contract, topic),
            expected,
            "unexpected {topic} event count from {contract:?}"
        );
    }

    /// Asserts no `topic` event was published by `contract`.
    pub fn assert_no_event(env: &Env, contract: &Address, topic: &str) {
        Self::assert_event_count(env, contract, topic, 0);
    }
}
