pub mod hh_api;

pub use hh_api::{
    CollectReport, HH_API_SOURCE_NAME, HhApiCollector, HhApiError, HhSearchQuery,
    NormalizedVacancy, normalize_company_key, normalize_title, strip_html_to_text,
};
