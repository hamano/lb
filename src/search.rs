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
    /// (0 .. N-1), drawn again for each request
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
    /// The filter split at every "%d"
    filter_parts: Vec<String>,
}

impl SearchJob {
    fn generate_filter(&self) -> String {
        use std::fmt::Write;
        let mut filter = String::with_capacity(self.args.filter.len() + 16);
        filter.push_str(&self.filter_parts[0]);
        if self.filter_parts.len() > 1 {
            let id = rand::rng().random_range(0..self.args.common.number.max(1));
            for part in &self.filter_parts[1..] {
                let _ = write!(filter, "{}{}", id, part);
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
            filter_parts: args.filter.split("%d").map(String::from).collect(),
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
