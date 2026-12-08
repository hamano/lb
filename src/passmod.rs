use async_trait::async_trait;
use clap::Args;
use ldap3::exop::PasswordModify;
use std::time::Instant;

use crate::lb::{check_rc, BaseJob, CommonArgs, HasCommonArgs, Job};

#[derive(Debug, Args, Clone)]
pub struct PassmodArgs {
    #[command(flatten)]
    pub common: CommonArgs,

    /// New password to set
    #[arg(short = 's', long = "new-password", default_value = "newpassword")]
    pub new_password: String,

    /// Old password (if not provided, server will not verify old password)
    #[arg(short = 'a', long = "old-password")]
    pub old_password: Option<String>,
}

impl HasCommonArgs for PassmodArgs {
    fn common(&self) -> &CommonArgs {
        &self.common
    }
}

pub struct PassmodJob {
    base: BaseJob,
    args: PassmodArgs,
}

#[async_trait]
impl Job for PassmodJob {
    type Args = PassmodArgs;
    const NAME: &'static str = "passmod";

    fn new(tid: usize, args: &Self::Args) -> Self {
        PassmodJob {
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
        let cn = self.base.seq_index();
        let user_dn = format!("cn={},{}", cn, self.args.common.base_dn);
        let exop = PasswordModify {
            user_id: Some(&user_dn),
            old_pass: self.args.old_password.as_deref(),
            new_pass: Some(&self.args.new_password),
        };
        let Some(ldap) = self.base.ldap() else {
            return false;
        };
        let start = Instant::now();
        let result = ldap.extended(exop).await;
        let outcome = match result {
            Ok(res) => check_rc(&res.1),
            Err(e) => Err(e.into()),
        };
        self.base.done(start, outcome)
    }
}
