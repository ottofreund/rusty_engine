#[cfg(debug_assertions)]
pub(crate) const SEARCH_RESPONSE_MARGIN: u64 = 65; //ms
#[cfg(not(debug_assertions))]
pub(crate) const SEARCH_RESPONSE_MARGIN: u64 = 15; //ms

const DEFAULT_STATIC_TIME: u64 = 5000;
const DEFAULT_MOVES_TO_GO: u64 = 28;
const MAX_MOVES_TO_GO: u64 = 60;

///Config defining HOW we search. <br>
///Might be mutated in between searches to dynamically adjust behaviour.
pub struct SearchConfig {
    pub search_mode: SearchMode,
    pub move_overhead_ms: u64,
    pub quiescence: bool,
    pub log_diagnostics: bool,
    pub log_uci_diagnostics: bool,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            search_mode: SearchMode::StaticTime(DEFAULT_STATIC_TIME),
            move_overhead_ms: SEARCH_RESPONSE_MARGIN,
            quiescence: true,
            log_diagnostics: false,
            log_uci_diagnostics: true,
        }
    }
}

impl SearchConfig {
    pub fn with_d(d: usize) -> Self {
        Self {
            search_mode: SearchMode::StaticDepth(d),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchMode {
    StaticDepth(usize),
    SoftNodes(u64),
    StaticTime(u64), //ms
    Clock {
        soft_ms: u64,
        hard_ms: u64,
    },
}

impl SearchMode {
    ///t: time in ms
    pub fn static_time_with_margin(t: u64) -> Self {
        Self::StaticTime(t.saturating_sub(SEARCH_RESPONSE_MARGIN))
    }

    pub fn time_control(
        remaining_ms: u64,
        increment_ms: u64,
        moves_to_go: Option<u64>,
        overhead_ms: u64,
    ) -> Self {
        let available_ms = u128::from(remaining_ms.saturating_sub(overhead_ms));
        let moves_to_go = moves_to_go.unwrap_or(DEFAULT_MOVES_TO_GO).clamp(1, MAX_MOVES_TO_GO);
        if moves_to_go == 1 {
            return Self::Clock {
                soft_ms: (available_ms * 4 / 5) as u64,
                hard_ms: available_ms as u64,
            };
        }

        let usable_increment_ms = u128::from(increment_ms) * 3 / 4;
        let base_soft_ms = available_ms / u128::from(moves_to_go) + usable_increment_ms;
        let base_hard_ms = (base_soft_ms * 4).max(5);
        // Round two thirds to the nearest millisecond.
        let clock_cap_ms = (available_ms * 2 + 1) / 3;
        Self::Clock {
            soft_ms: base_soft_ms.min(clock_cap_ms) as u64,
            hard_ms: base_hard_ms.min(clock_cap_ms) as u64,
        }
    }
}
