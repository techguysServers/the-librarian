//! Active agent time: how long the agent was working in a session, from its transcripts'
//! timestamps. It counts from a prompt to the agent's last reply, tool calls included, and never
//! the wait for the next prompt. The rules are in `docs/specs/usage-reporting.md` (Active time).

use chrono::{DateTime, Duration, Utc};
use std::collections::BTreeMap;

use super::hour_of;

/// The longest silence that still counts as work. A tool call waiting for a permission looks the
/// same as one that runs, and so does a laptop put to sleep.
const MAX_SILENCE: Duration = Duration::minutes(10);

/// One dated line of one transcript file.
#[derive(Debug, Clone)]
pub struct Event {
    pub at: DateTime<Utc>,
    /// The agent wrote this line, or was working when it was written (a tool result).
    pub agent: bool,
    /// The agent has work left after this line: a prompt to answer, a tool running.
    pub working: bool,
    /// A tool's result: the agent reads it at once, so if a prompt comes next the turn was over.
    pub result: bool,
    /// The API request of an assistant line: one reply is written as several lines.
    pub request: Option<String>,
}

pub type Span = (DateTime<Utc>, DateTime<Utc>);

/// The spans of work in one transcript file, in time order.
pub fn spans(mut events: Vec<Event>) -> Vec<Span> {
    events.sort_by_key(|e| e.at);
    events
        .windows(2)
        .filter_map(|w| {
            let (a, b) = (&w[0], &w[1]);
            let same_reply = a.request.is_some() && a.request == b.request;
            // Two prompts in a row with nothing from the agent between them show no work.
            if !(a.working || same_reply) || !(a.agent || b.agent) {
                return None;
            }
            // The turn ended on this result: what follows is the wait for the prompt.
            if a.result && !b.agent {
                return None;
            }
            if b.at - a.at <= MAX_SILENCE {
                return Some((a.at, b.at));
            }
            // Work that ends in a new prompt after a long silence had died before it.
            b.agent.then_some((a.at, a.at + MAX_SILENCE))
        })
        .collect()
}

/// Seconds covered by `spans` in each UTC hour. Overlaps (subagents running beside the main
/// agent, or beside each other) count once.
pub fn seconds_per_hour(mut spans: Vec<Span>) -> BTreeMap<DateTime<Utc>, u64> {
    spans.sort();
    let mut millis: BTreeMap<DateTime<Utc>, i64> = BTreeMap::new();
    let mut covered: Option<DateTime<Utc>> = None;
    for (start, end) in spans {
        let mut from = covered.map_or(start, |c| start.max(c));
        while from < end {
            let hour = hour_of(from);
            let to = end.min(hour + Duration::hours(1));
            *millis.entry(hour).or_default() += (to - from).num_milliseconds();
            from = to;
        }
        covered = Some(covered.map_or(end, |c| c.max(end)));
    }
    millis.into_iter().map(|(hour, ms)| (hour, ((ms + 500) / 1000) as u64)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(&format!("2026-12-01T{s}Z")).unwrap().with_timezone(&Utc)
    }
    fn prompt(t: &str) -> Event {
        Event { at: at(t), agent: false, working: true, result: false, request: None }
    }
    fn tool(t: &str) -> Event {
        Event { at: at(t), agent: true, working: true, result: false, request: None }
    }
    fn done(t: &str) -> Event {
        Event { at: at(t), agent: true, working: false, result: false, request: None }
    }
    fn result(t: &str) -> Event {
        Event { result: true, ..tool(t) }
    }
    fn total(events: Vec<Event>) -> u64 {
        seconds_per_hour(spans(events)).values().sum()
    }

    #[test]
    fn a_turn_counts_and_the_wait_for_the_next_prompt_does_not() {
        let turns = vec![prompt("10:00:00"), tool("10:00:10"), tool("10:02:00"), done("10:02:30"), prompt("10:07:30"), done("10:07:40")];
        assert_eq!(total(turns), 150 + 10);
    }

    #[test]
    fn the_wait_after_a_turn_that_ends_on_a_tool_result_does_not_count() {
        let turns = |last| vec![prompt("10:00:00"), tool("10:00:10"), last, prompt("10:07:00"), done("10:07:10")];
        assert_eq!(total(turns(result("10:02:00"))), 120 + 10, "no end marker");
        assert_eq!(total(turns(Event { working: false, ..result("10:02:00") })), 120 + 10, "end marker");
        // The agent carries on after a result: still work.
        assert_eq!(total(vec![prompt("10:00:00"), tool("10:00:10"), result("10:02:00"), done("10:07:00")]), 420);
    }

    #[test]
    fn a_long_silence_is_capped_and_a_dead_turn_is_not_counted() {
        assert_eq!(total(vec![tool("10:00:00"), tool("13:00:00"), done("13:00:05")]), 600 + 5);
        assert_eq!(total(vec![tool("10:00:00"), prompt("13:00:00"), done("13:00:05")]), 5);
        assert_eq!(total(vec![prompt("10:00:00"), prompt("10:05:00")]), 0);
    }

    #[test]
    fn a_prompt_typed_while_the_agent_works_does_not_stop_the_clock() {
        assert_eq!(total(vec![tool("10:00:00"), prompt("10:01:00"), tool("10:02:00"), done("10:02:10")]), 130);
    }

    #[test]
    fn the_lines_of_one_reply_are_one_piece_of_work() {
        let mut first = done("10:00:00");
        first.request = Some("r1".into());
        let mut last = done("10:00:30");
        last.request = Some("r1".into());
        assert_eq!(total(vec![first, last]), 30);
    }

    #[test]
    fn overlaps_count_once_and_hours_are_split() {
        let got = seconds_per_hour(vec![
            (at("10:50:00"), at("11:10:00")),
            (at("10:55:00"), at("11:05:00")),
            (at("11:08:00"), at("11:12:00")),
        ]);
        assert_eq!(got.into_iter().collect::<Vec<_>>(), vec![(at("10:00:00"), 600), (at("11:00:00"), 720)]);
    }
}
