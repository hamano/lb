use async_trait::async_trait;
use clap::Args;
use std::time::Instant;

use crate::lb::{check_rc, BaseJob, CommonArgs, HasCommonArgs, Job};

#[derive(Debug, Args, Clone)]
pub struct DeleteArgs {
    #[command(flatten)]
    pub common: CommonArgs,
}

impl HasCommonArgs for DeleteArgs {
    fn common(&self) -> &CommonArgs {
        &self.common
    }
}

pub struct DeleteJob {
    base: BaseJob,
    args: DeleteArgs,
}

#[async_trait]
impl Job for DeleteJob {
    type Args = DeleteArgs;
    const NAME: &'static str = "delete";
    const ONCE_PER_ENTRY: bool = true;

    fn new(tid: usize, args: &Self::Args) -> Self {
        DeleteJob {
            base: BaseJob::new(tid),
            args: args.clone(),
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
        let cn = self.base.start_index + self.base.count;
        let dn = format!("cn={},{}", cn, self.args.common.base_dn);
        let Some(ldap) = self.base.ldap() else {
            return false;
        };
        let start = Instant::now();
        let result = ldap.delete(&dn).await;
        let outcome = match result {
            Ok(res) => check_rc(&res),
            Err(e) => Err(e.into()),
        };
        self.base.done(start, outcome)
    }
}
