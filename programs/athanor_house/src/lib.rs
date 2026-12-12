//! The Athanor tokens (ATHR).
//!
//! The curve program pays the house 1% of the INGOT minted by every purchase and 1% of the USDC paid by
//! every sale. With this program, the house is not a wallet: it is this program's `house` address
//! (a PDA), set once as the house when the curve is initialized. The fees arrive in two token accounts
//! whose authority is that address, and they are shared out pro rata to the 1,000 Athanor tokens.
//!
//! ATHR is a standard SPL token with 6 decimals: 1,000,000,000 micro-ATHR, all minted once to
//! one account at `initialize`, after which the mint has no authority (nobody can mint more) and no
//! freeze authority. Undeposited ATHR moves freely between wallets. To receive, a holder deposits
//! ATHR here; every fee that arrives is shared among the ATHR deposited at that moment; a position
//! claims whenever it likes, and withdrawing pays what it is owed first (the USDC part waits on the
//! position while a USDC account is frozen). A deposit needs the house's USDC from past sales moved
//! here first (the curve's `pay_house`). While nothing is deposited, fees wait and go to the first ATHR
//! deposited after.
//!
//! There is no administrative instruction: `initialize` once, by the upgrade authority (which is burned
//! with the curve's), then `deposit`, `withdraw` and `claim`, each acting only on the signer's position.
//! Every rounding favours the fee accounts (`math.rs`, the same arithmetic as `model/athanor_house.py`).

use anchor_lang::prelude::*;
use anchor_spl::associated_token::AssociatedToken;
use anchor_spl::token::spl_token::instruction::AuthorityType;
use anchor_spl::token::{self, Mint, MintTo, SetAuthority, Token, TokenAccount, TransferChecked};

pub mod math;
pub mod metadata;

/// The program's address: on mainnet (`--features mainnet`) and on devnet / in the tests.
#[cfg(feature = "mainnet")]
declare_id!("wyuGAnM4uLh8TcXU2tMPmmZkBKSJJGGPkzXvge8Ffvs");
#[cfg(not(feature = "mainnet"))]
declare_id!("FB9DEcHNKVSBT1ep771qWA68wVcz2iW55pyznd8dbnHY");

/// The curve program whose house this is. Its INGOT mint and the house's INGOT fee account are its PDAs.
#[cfg(feature = "mainnet")]
pub const CURVE_PROGRAM: Pubkey = pubkey!("3Rh4mTiG9ihVsy9tFjGPqh4wNrJ2QTjQ8hXwM8qmuCT9");
#[cfg(not(feature = "mainnet"))]
pub const CURVE_PROGRAM: Pubkey = pubkey!("9hgTXnMSPRB7bYkfvK3UxRFeSX1kgGXNHSLh47CPpLa9");
pub const CURVE_MINT_SEED: &[u8] = b"ingot_mint";
pub const CURVE_HOUSE_INGOT_SEED: &[u8] = b"house_ingot";
pub const CURVE_CONFIG_SEED: &[u8] = b"config";
/// Where the curve's `Config.house_owed` sits in its account data: the 8-byte discriminator, version
/// and bump (1 + 1), eight addresses (8 × 32), reserve, burned_total, custody_total, started (4 × 8)
/// and the starter's address (32). Checked against the curve's own account by the tests.
pub const CURVE_HOUSE_OWED_AT: usize = 8 + 1 + 1 + 8 * 32 + 4 * 8 + 32;

pub const STATE_SEED: &[u8] = b"state";
pub const HOUSE_SEED: &[u8] = b"house";
pub const ATHR_MINT_SEED: &[u8] = b"athr_mint";
pub const ESCROW_SEED: &[u8] = b"athr_escrow";
pub const HOUSE_USDC_SEED: &[u8] = b"house_usdc";
pub const POSITION_SEED: &[u8] = b"position";
pub const DECIMALS: u8 = 6;
/// The official USDC mint, required by the mainnet build (`--features mainnet`); devnet and the tests use a test mint.
pub const MAINNET_USDC_MINT: Pubkey = pubkey!("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v");

pub fn curve_pda(seed: &[u8]) -> Pubkey {
    Pubkey::find_program_address(&[seed], &CURVE_PROGRAM).0
}

#[program]
pub mod athanor_house {
    use super::*;

    /// Once, by the upgrade authority: creates the ATHR mint, mints all 1,000 ATHR to `recipient`,
    /// writes the token's name, symbol and image link (immutable), removes the mint authority, and
    /// creates the house's USDC fee account and the escrow.
    pub fn initialize(ctx: Context<Initialize>, name: String, symbol: String, uri: String) -> Result<()> {
        require!(metadata::valid(&name, &symbol, &uri), AthrError::InvalidMetadata);
        #[cfg(feature = "mainnet")]
        require_keys_eq!(ctx.accounts.usdc_mint.key(), MAINNET_USDC_MINT, AthrError::NotPinned);
        let s = &mut ctx.accounts.state;
        s.bump = ctx.bumps.state;
        s.house_bump = ctx.bumps.house;
        s.athr_mint = ctx.accounts.athr_mint.key();
        s.escrow = ctx.accounts.escrow.key();
        s.usdc_mint = ctx.accounts.usdc_mint.key();
        s.ingot_mint = curve_pda(CURVE_MINT_SEED);
        s.house_usdc = ctx.accounts.house_usdc.key();
        s.house_ingot = curve_pda(CURVE_HOUSE_INGOT_SEED);
        s.deposited = 0;
        s.ingot = Stream::default();
        s.usdc = Stream::default();

        let seeds: &[&[u8]] = &[HOUSE_SEED, &[ctx.bumps.house]];
        let signer = &[seeds];
        let tp = ctx.accounts.token_program.key();
        token::mint_to(
            CpiContext::new_with_signer(
                tp,
                MintTo {
                    mint: ctx.accounts.athr_mint.to_account_info(),
                    to: ctx.accounts.recipient_athr.to_account_info(),
                    authority: ctx.accounts.house.to_account_info(),
                },
                signer,
            ),
            math::SUPPLY,
        )?;
        metadata::create(
            &ctx.accounts.athr_metadata.to_account_info(),
            &ctx.accounts.athr_mint.to_account_info(),
            &ctx.accounts.house.to_account_info(),
            &ctx.accounts.payer.to_account_info(),
            &ctx.accounts.system_program.to_account_info(),
            &ctx.accounts.rent.to_account_info(),
            &ctx.accounts.token_metadata_program.to_account_info(),
            &name,
            &symbol,
            &uri,
            signer,
        )?;
        token::set_authority(
            CpiContext::new_with_signer(
                tp,
                SetAuthority { current_authority: ctx.accounts.house.to_account_info(), account_or_mint: ctx.accounts.athr_mint.to_account_info() },
                signer,
            ),
            AuthorityType::MintTokens,
            None,
        )?;
        emit!(AthrInitialized {
            athr_mint: s.athr_mint,
            house: ctx.accounts.house.key(),
            recipient: ctx.accounts.recipient.key(),
            supply: math::SUPPLY,
        });
        Ok(())
    }

    /// Deposits `amount` micro-ATHR from the signer's wallet. From now on they receive.
    ///
    /// Only once the curve has moved the house's USDC from past sales here (`pay_house`, which anyone
    /// can call in the same transaction): otherwise a deposit made just before it could take a share of
    /// fees earned while it was not deposited. While USDC's issuer keeps the house's USDC account frozen,
    /// `pay_house` cannot run, so the deposit does not wait for it: otherwise nobody could deposit, the
    /// INGOT stream included, for as long as the freeze lasts. A deposit made then shares the USDC that
    /// arrives after the thaw.
    pub fn deposit(ctx: Context<Deposit>, amount: u64) -> Result<()> {
        require!(amount > 0, AthrError::ZeroAmount);
        let a = ctx.accounts;
        require!(a.house_usdc.is_frozen() || curve_house_owed(&a.curve_config)? == 0, AthrError::HouseNotPaid);
        let house = Pubkey::create_program_address(&[HOUSE_SEED, &[a.state.house_bump]], &crate::ID).map_err(|_| error!(AthrError::InvariantBroken))?;
        require_keys_eq!(a.house_ingot.owner, house, AthrError::InvariantBroken);
        require_keys_eq!(a.house_usdc.owner, house, AthrError::InvariantBroken);
        sync(&mut a.state, a.house_ingot.amount, a.house_usdc.amount)?;
        if a.position.owner == Pubkey::default() {
            a.position.owner = a.owner.key();
            a.position.bump = ctx.bumps.position;
        }
        settle(&a.state, &mut a.position)?;
        token::transfer_checked(
            CpiContext::new(
                a.token_program.key(),
                TransferChecked {
                    from: a.owner_athr.to_account_info(),
                    mint: a.athr_mint.to_account_info(),
                    to: a.escrow.to_account_info(),
                    authority: a.owner.to_account_info(),
                },
            ),
            amount,
            DECIMALS,
        )?;
        a.position.athr = a.position.athr.checked_add(amount).ok_or(AthrError::MathOverflow)?;
        a.state.deposited = a.state.deposited.checked_add(amount).ok_or(AthrError::MathOverflow)?;
        a.escrow.reload()?;
        require!(a.escrow.amount >= a.state.deposited, AthrError::InvariantBroken);
        emit!(Deposited { owner: a.owner.key(), amount, position: a.position.athr, deposited: a.state.deposited });
        Ok(())
    }

    /// Pays the signer's position what it is owed, then returns `amount` micro-ATHR to its wallet.
    pub fn withdraw(ctx: Context<Withdraw>, amount: u64) -> Result<()> {
        require!(amount > 0, AthrError::ZeroAmount);
        let a = ctx.accounts;
        require!(a.position.athr >= amount, AthrError::NotDeposited);
        let (ingot, usdc) = pay_out(&mut a.state, &mut a.position, &a.pay)?;
        let seeds: &[&[u8]] = &[HOUSE_SEED, &[a.state.house_bump]];
        token::transfer_checked(
            CpiContext::new_with_signer(
                a.pay.token_program.key(),
                TransferChecked {
                    from: a.escrow.to_account_info(),
                    mint: a.athr_mint.to_account_info(),
                    to: a.owner_athr.to_account_info(),
                    authority: a.pay.house.to_account_info(),
                },
                &[seeds],
            ),
            amount,
            DECIMALS,
        )?;
        a.position.athr -= amount;
        a.state.deposited -= amount;
        a.escrow.reload()?;
        require!(a.escrow.amount >= a.state.deposited, AthrError::InvariantBroken);
        emit!(Withdrawn { owner: a.pay.owner.key(), amount, position: a.position.athr, deposited: a.state.deposited, ingot, usdc });
        Ok(())
    }

    /// Pays the signer's position what it is owed, in INGOT and USDC.
    pub fn claim(ctx: Context<Claim>) -> Result<()> {
        let a = ctx.accounts;
        let (ingot, usdc) = pay_out(&mut a.state, &mut a.position, &a.pay)?;
        emit!(Claimed { owner: a.pay.owner.key(), ingot, usdc });
        Ok(())
    }
}

/// The curve's `house_owed`: the house's USDC from sales still waiting in the curve's vault.
fn curve_house_owed(config: &AccountInfo) -> Result<u64> {
    let d = config.try_borrow_data()?;
    require!(d.len() >= CURVE_HOUSE_OWED_AT + 8, AthrError::InvariantBroken);
    Ok(u64::from_le_bytes(d[CURVE_HOUSE_OWED_AT..CURVE_HOUSE_OWED_AT + 8].try_into().unwrap()))
}

/// Shares out what arrived on both streams since the last operation.
fn sync(s: &mut State, ingot_balance: u64, usdc_balance: u64) -> Result<()> {
    let d = s.deposited;
    math::sync(&mut s.ingot.acc, &mut s.ingot.booked, s.ingot.claimed, ingot_balance, d).ok_or(AthrError::MathOverflow)?;
    math::sync(&mut s.usdc.acc, &mut s.usdc.booked, s.usdc.claimed, usdc_balance, d).ok_or(AthrError::MathOverflow)?;
    Ok(())
}

fn settle(s: &State, p: &mut Position) -> Result<()> {
    math::settle(p.athr, s.ingot.acc, &mut p.acc_ingot, &mut p.owed_ingot).ok_or(AthrError::MathOverflow)?;
    math::settle(p.athr, s.usdc.acc, &mut p.acc_usdc, &mut p.owed_usdc).ok_or(AthrError::MathOverflow)?;
    Ok(())
}

/// Sync, settle, pay what is owed (rounded down), and check that the fee accounts still cover the rest.
///
/// If the house's USDC account or the owner's is frozen (USDC's issuer can freeze accounts), the USDC
/// part stays owed on the position, to claim once it is not: the INGOT is paid and the ATHR can be
/// withdrawn either way.
fn pay_out<'info>(s: &mut Account<'info, State>, p: &mut Account<'info, Position>, a: &PayAccounts<'info>) -> Result<(u64, u64)> {
    sync(s, a.house_ingot.amount, a.house_usdc.amount)?;
    settle(s, p)?;
    let ingot = math::take(&mut p.owed_ingot).ok_or(AthrError::MathOverflow)?;
    let usdc = if a.house_usdc.is_frozen() || a.owner_usdc.is_frozen() { 0 } else { math::take(&mut p.owed_usdc).ok_or(AthrError::MathOverflow)? };
    let seeds: &[&[u8]] = &[HOUSE_SEED, &[s.house_bump]];
    let tp = a.token_program.key();
    for (amount, from, mint, to) in [
        (ingot, &a.house_ingot, &a.ingot_mint, &a.owner_ingot),
        (usdc, &a.house_usdc, &a.usdc_mint, &a.owner_usdc),
    ] {
        if amount > 0 {
            token::transfer_checked(
                CpiContext::new_with_signer(
                    tp,
                    TransferChecked {
                        from: from.to_account_info(),
                        mint: mint.to_account_info(),
                        to: to.to_account_info(),
                        authority: a.house.to_account_info(),
                    },
                    &[seeds],
                ),
                amount,
                DECIMALS,
            )?;
        }
    }
    s.ingot.claimed = s.ingot.claimed.checked_add(ingot).ok_or(AthrError::MathOverflow)?;
    s.usdc.claimed = s.usdc.claimed.checked_add(usdc).ok_or(AthrError::MathOverflow)?;
    let ib = a.house_ingot.amount.checked_sub(ingot).ok_or(AthrError::InvariantBroken)?;
    let ub = a.house_usdc.amount.checked_sub(usdc).ok_or(AthrError::InvariantBroken)?;
    require!(math::solvent(s.ingot.booked, s.ingot.claimed, ib), AthrError::InvariantBroken);
    require!(math::solvent(s.usdc.booked, s.usdc.claimed, ub), AthrError::InvariantBroken);
    Ok((ingot, usdc))
}

// ------------------------------------------------------------------------------------------ state

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, InitSpace)]
pub struct Stream {
    pub acc: u128,
    pub booked: u128,
    pub claimed: u64,
}

#[account]
#[derive(InitSpace)]
pub struct State {
    pub bump: u8,
    pub house_bump: u8,
    pub athr_mint: Pubkey,
    pub escrow: Pubkey,
    pub usdc_mint: Pubkey,
    pub ingot_mint: Pubkey,
    pub house_usdc: Pubkey,
    pub house_ingot: Pubkey,
    /// Micro-ATHR deposited in total.
    pub deposited: u64,
    pub ingot: Stream,
    pub usdc: Stream,
}

#[account]
#[derive(InitSpace)]
pub struct Position {
    pub owner: Pubkey,
    pub bump: u8,
    pub athr: u64,
    pub acc_ingot: u128,
    pub acc_usdc: u128,
    /// Owed, times SCALE (the fraction below one micro-unit stays here).
    pub owed_ingot: u128,
    pub owed_usdc: u128,
}

// ------------------------------------------------------------------------------------- accounts

#[derive(Accounts)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,

    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ AthrError::NotUpgradeAuthority)]
    pub program: Program<'info, program::AthanorHouse>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ AthrError::NotUpgradeAuthority)]
    pub program_data: Box<Account<'info, ProgramData>>,

    #[account(init, payer = payer, space = 8 + State::INIT_SPACE, seeds = [STATE_SEED], bump)]
    pub state: Box<Account<'info, State>>,

    /// CHECK: the house address (a PDA of this program, no data): the authority of the fee accounts,
    /// the escrow and, for this instruction only, the ATHR mint. It is passed as the house to the curve.
    #[account(seeds = [HOUSE_SEED], bump)]
    pub house: UncheckedAccount<'info>,

    #[account(init, payer = payer, seeds = [ATHR_MINT_SEED], bump, mint::decimals = DECIMALS, mint::authority = house)]
    pub athr_mint: Box<Account<'info, Mint>>,

    #[account(init, payer = payer, seeds = [ESCROW_SEED], bump, token::mint = athr_mint, token::authority = house)]
    pub escrow: Box<Account<'info, TokenAccount>>,

    #[account(constraint = usdc_mint.decimals == DECIMALS @ AthrError::WrongDecimals)]
    pub usdc_mint: Box<Account<'info, Mint>>,

    #[account(init, payer = payer, seeds = [HOUSE_USDC_SEED], bump, token::mint = usdc_mint, token::authority = house)]
    pub house_usdc: Box<Account<'info, TokenAccount>>,

    /// CHECK: the wallet that receives all 1,000 ATHR; only its address is used.
    pub recipient: UncheckedAccount<'info>,
    #[account(init, payer = payer, associated_token::mint = athr_mint, associated_token::authority = recipient)]
    pub recipient_athr: Box<Account<'info, TokenAccount>>,

    /// CHECK: the ATHR token's metadata account (Metaplex); checked by address.
    #[account(mut, address = metadata::metadata_pda(&athr_mint.key()))]
    pub athr_metadata: UncheckedAccount<'info>,
    /// CHECK: the Token Metadata program, checked by address.
    #[account(address = metadata::TOKEN_METADATA_PROGRAM)]
    pub token_metadata_program: UncheckedAccount<'info>,
    pub rent: Sysvar<'info, Rent>,

    pub token_program: Program<'info, Token>,
    pub associated_token_program: Program<'info, AssociatedToken>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Deposit<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,

    #[account(mut, seeds = [STATE_SEED], bump = state.bump)]
    pub state: Box<Account<'info, State>>,

    #[account(init_if_needed, payer = owner, space = 8 + Position::INIT_SPACE, seeds = [POSITION_SEED, owner.key().as_ref()], bump)]
    pub position: Box<Account<'info, Position>>,

    #[account(address = state.athr_mint)]
    pub athr_mint: Box<Account<'info, Mint>>,
    #[account(mut, token::mint = athr_mint, token::authority = owner)]
    pub owner_athr: Box<Account<'info, TokenAccount>>,
    #[account(mut, address = state.escrow)]
    pub escrow: Box<Account<'info, TokenAccount>>,

    #[account(address = state.house_ingot)]
    pub house_ingot: Box<Account<'info, TokenAccount>>,
    #[account(address = state.house_usdc)]
    pub house_usdc: Box<Account<'info, TokenAccount>>,

    /// CHECK: the curve's config, read only for `house_owed`; checked by address and owner.
    #[account(address = curve_pda(CURVE_CONFIG_SEED), owner = CURVE_PROGRAM)]
    pub curve_config: UncheckedAccount<'info>,

    pub token_program: Program<'info, Token>,
    pub system_program: Program<'info, System>,
}

/// What paying a position needs; shared by `withdraw` and `claim`.
#[derive(Accounts)]
pub struct PayAccounts<'info> {
    pub owner: Signer<'info>,

    /// CHECK: the house PDA, the authority of the fee accounts and the escrow.
    #[account(seeds = [HOUSE_SEED], bump)]
    pub house: UncheckedAccount<'info>,

    /// CHECK: checked by address; the curve's INGOT mint.
    #[account(address = curve_pda(CURVE_MINT_SEED))]
    pub ingot_mint: Box<Account<'info, Mint>>,
    pub usdc_mint: Box<Account<'info, Mint>>,

    #[account(mut, address = curve_pda(CURVE_HOUSE_INGOT_SEED), token::authority = house)]
    pub house_ingot: Box<Account<'info, TokenAccount>>,
    #[account(mut, seeds = [HOUSE_USDC_SEED], bump, token::mint = usdc_mint, token::authority = house)]
    pub house_usdc: Box<Account<'info, TokenAccount>>,

    /// Where the INGOT goes: an account of the signer's own (never the house's own fee account). What a
    /// position is owed can only be paid into the owner's wallet, so a fake or hijacked interface
    /// cannot have it paid to someone else.
    #[account(mut, token::mint = ingot_mint, token::authority = owner, constraint = owner_ingot.key() != house_ingot.key() @ AthrError::InvariantBroken)]
    pub owner_ingot: Box<Account<'info, TokenAccount>>,
    /// Where the USDC goes: an account of the signer's own (never the house's own fee account).
    #[account(mut, token::mint = usdc_mint, token::authority = owner, constraint = owner_usdc.key() != house_usdc.key() @ AthrError::InvariantBroken)]
    pub owner_usdc: Box<Account<'info, TokenAccount>>,

    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct Withdraw<'info> {
    pub pay: PayAccounts<'info>,

    #[account(mut, seeds = [STATE_SEED], bump = state.bump)]
    pub state: Account<'info, State>,
    /// The signer's own position: the address is derived from the signer, so no other one fits.
    #[account(mut, seeds = [POSITION_SEED, pay.owner.key().as_ref()], bump = position.bump)]
    pub position: Account<'info, Position>,

    #[account(address = state.athr_mint)]
    pub athr_mint: Box<Account<'info, Mint>>,
    #[account(mut, token::mint = athr_mint, token::authority = pay.owner)]
    pub owner_athr: Box<Account<'info, TokenAccount>>,
    #[account(mut, address = state.escrow)]
    pub escrow: Box<Account<'info, TokenAccount>>,
}

#[derive(Accounts)]
pub struct Claim<'info> {
    pub pay: PayAccounts<'info>,

    #[account(mut, seeds = [STATE_SEED], bump = state.bump)]
    pub state: Account<'info, State>,
    /// The signer's own position: the address is derived from the signer, so no other one fits.
    #[account(mut, seeds = [POSITION_SEED, pay.owner.key().as_ref()], bump = position.bump)]
    pub position: Account<'info, Position>,
}

// ---------------------------------------------------------------------------------------- events

#[event]
pub struct AthrInitialized {
    pub athr_mint: Pubkey,
    pub house: Pubkey,
    pub recipient: Pubkey,
    pub supply: u64,
}

#[event]
pub struct Deposited {
    pub owner: Pubkey,
    pub amount: u64,
    pub position: u64,
    pub deposited: u64,
}

#[event]
pub struct Withdrawn {
    pub owner: Pubkey,
    pub amount: u64,
    pub position: u64,
    pub deposited: u64,
    pub ingot: u64,
    pub usdc: u64,
}

#[event]
pub struct Claimed {
    pub owner: Pubkey,
    pub ingot: u64,
    pub usdc: u64,
}

#[error_code]
pub enum AthrError {
    #[msg("Only the upgrade authority can initialize, once")]
    NotUpgradeAuthority,
    #[msg("The USDC mint must have 6 decimals")]
    WrongDecimals,
    #[msg("The amount must be above zero")]
    ZeroAmount,
    #[msg("Not that much ATHR deposited")]
    NotDeposited,
    #[msg("Arithmetic overflow")]
    MathOverflow,
    #[msg("An invariant of the Athanor tokens would break")]
    InvariantBroken,
    #[msg("The token's name (1 to 32), symbol (1 to 10) or link (at most 200) is out of bounds")]
    InvalidMetadata,
    #[msg("The house's USDC from sales is still in the curve's vault: call the curve's pay_house first")]
    HouseNotPaid,
    #[msg("The mainnet build takes only the official USDC mint")]
    NotPinned,
}
