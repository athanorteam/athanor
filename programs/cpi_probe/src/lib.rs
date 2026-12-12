//! A test-only program, never deployed anywhere. It acts on the Athanor programs through cross-program
//! calls (CPI), signing with its own derived address ["agent"] (a PDA: there is no private key), the
//! way a joint-migration program (docs/plan-b-migrare.md) or a router such as Jupiter would. Used by
//! `programs/athanor/tests/test_cpi.rs`.
use anchor_lang::prelude::*;
use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use anchor_lang::solana_program::program::invoke_signed;

declare_id!("HbrMfhLK5UnhdocNpKDk2J5JkCYKWCWEdS7VF5YyeN6r");

pub const AGENT_SEED: &[u8] = b"agent";

pub fn agent() -> Pubkey {
    Pubkey::find_program_address(&[AGENT_SEED], &ID).0
}

#[program]
pub mod cpi_probe {
    use super::*;

    /// Calls `target` with `data` and the remaining accounts, in their order; the agent signs.
    pub fn forward<'info>(ctx: Context<'info, Forward<'info>>, data: Vec<u8>) -> Result<()> {
        let (agent, bump) = Pubkey::find_program_address(&[AGENT_SEED], ctx.program_id);
        let metas: Vec<AccountMeta> = ctx
            .remaining_accounts
            .iter()
            .map(|a| AccountMeta { pubkey: *a.key, is_signer: a.is_signer || *a.key == agent, is_writable: a.is_writable })
            .collect();
        let ix = Instruction { program_id: ctx.accounts.target.key(), accounts: metas, data };
        let mut infos = ctx.remaining_accounts.to_vec();
        infos.push(ctx.accounts.target.to_account_info());
        invoke_signed(&ix, &infos, &[&[AGENT_SEED, &[bump]]])?;
        Ok(())
    }
}

#[derive(Accounts)]
pub struct Forward<'info> {
    /// CHECK: the program called (a test program: nothing is checked).
    pub target: UncheckedAccount<'info>,
}
