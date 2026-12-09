use async_trait::async_trait;
use clap::{Args, ValueEnum};
use ldap3::Scope;
use rand::Rng;
use std::time::Instant;

use crate::lb::{check_rc, BaseJob, CommonArgs, Failure, HasCommonArgs, Job};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SearchScope {
    Base,
    One,
    Sub,
}

impl From<SearchScope> for Scope {
    fn from(s: SearchScope) -> Self {
        match s {
            SearchScope::Base => Scope::Base,
            SearchScope::One => Scope::OneLevel,
            SearchScope::Sub => Scope::Subtree,
        }
    }
}

#[derive(Debug, Args, Clone)]
pub struct SearchArgs {
    #[command(flatten)]
    pub common: CommonArgs,

    /// Search scope
    #[arg(short = 's', long, value_enum, default_value = "sub")]
    pub scope: SearchScope,

    /// Search filter.  Every %d is replaced with a random entry number
    /// (0 .. N-1), drawn again for each request; every %t with the time
    /// 2000-01-01 00:00:00 UTC plus that many seconds, as a GeneralizedTime
    /// (20000101000000Z for 0)
    #[arg(short = 'f', long, default_value = "(cn=%d)")]
    pub filter: String,

    /// Attributes to retrieve (comma-separated), "1.1" for no attributes
    #[arg(short = 'a', long, default_value = "1.1")]
    pub attributes: String,
}

impl HasCommonArgs for SearchArgs {
    fn common(&self) -> &CommonArgs {
        &self.common
    }
}

pub struct SearchJob {
    base: BaseJob,
    args: SearchArgs,
    attrs: Vec<String>,
    /// The filter, split at every "%d" and "%t"
    filter_parts: Vec<Piece>,
    /// The filter has a %d or a %t
    random: bool,
}

/// A piece of the search filter
enum Piece {
    Text(String),
    /// %d: the entry number
    Number,
    /// %t: 2000-01-01 00:00:00 UTC plus the entry number in seconds
    Time,
}

fn parse_filter(filter: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut chars = filter.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.peek() {
                Some('d') | Some('t') => {
                    let p = if chars.next() == Some('d') { Piece::Number } else { Piece::Time };
                    if !text.is_empty() {
                        pieces.push(Piece::Text(std::mem::take(&mut text)));
                    }
                    pieces.push(p);
                    continue;
                }
                _ => {}
            }
        }
        text.push(c);
    }
    if !text.is_empty() {
        pieces.push(Piece::Text(text));
    }
    pieces
}

/// GeneralizedTime (YYYYMMDDHHMMSSZ) of a Unix time
pub fn generalized_time(t: u64) -> String {
    let (days, secs) = ((t / 86400) as i64, t % 86400);
    // civil_from_days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}Z",
        y,
        m,
        d,
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// 2000-01-01 00:00:00 UTC, the time %t starts from
const TIME_BASE: u64 = 946684800;

impl SearchJob {
    fn generate_filter(&self) -> String {
        use std::fmt::Write;
        if !self.random {
            return self.args.filter.clone();
        }
        let id = rand::rng().random_range(0..self.args.common.number.max(1));
        let mut filter = String::with_capacity(self.args.filter.len() + 32);
        for piece in &self.filter_parts {
            match piece {
                Piece::Text(s) => filter.push_str(s),
                Piece::Number => {
                    let _ = write!(filter, "{}", id);
                }
                Piece::Time => filter.push_str(&generalized_time(TIME_BASE + id as u64)),
            }
        }
        filter
    }
}

#[async_trait]
impl Job for SearchJob {
    type Args = SearchArgs;
    const NAME: &'static str = "search";

    fn new(tid: usize, args: &Self::Args) -> Self {
        let attrs: Vec<String> = args
            .attributes
            .split(',')
            .map(|s| s.trim().to_string())
            .collect();

        SearchJob {
            base: BaseJob::new(tid),
            args: args.clone(),
            attrs,
            filter_parts: parse_filter(&args.filter),
            random: parse_filter(&args.filter)
                .iter()
                .any(|p| !matches!(p, Piece::Text(_))),
        }
    }

    fn args(&self) -> &Self::Args {
        &self.args
    }

    fn base(&mut self) -> &mut BaseJob {
        &mut self.base
    }

    async fn prepare(&mut self) -> bool {
        let common = self.args.common();
        self.base.bind(&common.bind_dn, &common.bind_pw).await
    }

    async fn request(&mut self) -> bool {
        let filter = self.generate_filter();
        let scope: Scope = self.args.scope.into();
        let attrs: Vec<&str> = self.attrs.iter().map(|s| s.as_str()).collect();
        let Some(ldap) = self.base.ldap() else {
            return false;
        };
        let start = Instant::now();
        let result = ldap
            .search(&self.args.common.base_dn, scope, &filter, attrs)
            .await;
        // A search that finds nothing is counted as failed: the benchmark
        // is meant to read entries, and an empty result usually means that
        // the entries were not loaded
        let outcome = match result {
            Ok(res) if res.1.rc != 0 => check_rc(&res.1),
            Ok(res) if res.0.is_empty() => Err(Failure::new("no entries", filter)),
            Ok(_) => Ok(()),
            Err(e) => Err(e.into()),
        };
        self.base.done(start, outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generalized_time_known_values() {
        assert_eq!(generalized_time(0), "19700101000000Z");
        assert_eq!(generalized_time(TIME_BASE), "20000101000000Z");
        assert_eq!(generalized_time(TIME_BASE + 86399), "20000101235959Z");
        assert_eq!(generalized_time(TIME_BASE + 86400 * 60), "20000301000000Z"); // 2000 is a leap year
        assert_eq!(generalized_time(1_800_000_000), "20270115080000Z");
    }

    #[test]
    fn filter_pieces() {
        let p = parse_filter("(&(t>=%t)(t<=%t)(cn=%d)(x=100%))");
        let kinds: Vec<&str> = p
            .iter()
            .map(|x| match x {
                Piece::Text(_) => "s",
                Piece::Number => "d",
                Piece::Time => "t",
            })
            .collect();
        assert_eq!(kinds, ["s", "t", "s", "t", "s", "d", "s"]);
    }
}
