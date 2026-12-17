mod move_picker;
pub mod search_config;
pub mod search_data;
pub mod searcher;
pub mod see;
pub mod tt;

pub const MATE_EVAL: i16 = 25_000;
pub const MATE_BOUND: i16 = MATE_EVAL - 1000;
