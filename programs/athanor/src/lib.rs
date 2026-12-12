//! Athanor: INGOT on a bonding curve in USDC.
//!
//! Stages 3–5: the curve in integers, buying and selling, the burn, the house fees; accounts that
//! enter only with a code, the three lots with linear unlocking, partial early exit and auto-renew;
//! the code's 2% commission for life with its cap and the 72-hour pending buckets; the daily Forge,
//! shared out at 12:00 UTC in proportion to weighted locked INGOT (`forge.rs`).
//!
//! What the program guarantees:
//!   - USDC leaves the vault only through a sale on the curve, priced by the curve. No instruction
//!     moves the vault, the Forge or anyone's locked INGOT to an address chosen by someone else.
//!   - The vault reserve `R` is the curve's only primary state; the position is derived from it.
//!   - Every rounding favours the vault, and on lots whoever stays locked.
//!   - After every instruction that moves value the program checks its invariants and fails the
//!     transaction if one does not hold: the vault holds at least `R`; the reserve never falls below
//!     what the curve owes for every INGOT ever issued, `R ≥ R_down(supply + burned_total)`; the
//!     custody account holds at least what the accounts are owed; the Forge holds at least what it
//!     has shared out and not yet paid.
//!
//! The curve, the split rules, the lots and the codes are exact ports of the reference model in
//! `model/` (`intcurve.py`, `intprotocol.py`).
use anchor_lang::prelude::*;
use anchor_spl::token::{self, Burn, Mint, MintTo, Token, TokenAccount, TransferChecked};

pub mod codes;
pub mod curve;
pub mod curve_table;
pub mod forge;
pub mod metadata;
pub mod rules;
pub mod vesting;

use forge::{ForgeAccount, ForgeState, Pages};
use vesting::{Holdings, VestError};

/// The program's address: on mainnet (`--features mainnet`) and on devnet / in the tests.
#[cfg(feature = "mainnet")]
declare_id!("3Rh4mTiG9ihVsy9tFjGPqh4wNrJ2QTjQ8hXwM8qmuCT9");
#[cfg(not(feature = "mainnet"))]
declare_id!("9hgTXnMSPRB7bYkfvK3UxRFeSX1kgGXNHSLh47CPpLa9");

/// INGOT and USDC both use 6 decimals.
pub const DECIMALS: u8 = 6;

pub const CONFIG_SEED: &[u8] = b"config";
pub const MINT_SEED: &[u8] = b"ingot_mint";
pub const VAULT_SEED: &[u8] = b"vault";
pub const FORGE_SEED: &[u8] = b"forge";
pub const HOUSE_INGOT_SEED: &[u8] = b"house_ingot";
pub const CUSTODY_SEED: &[u8] = b"custody";
pub const USER_SEED: &[u8] = b"user";
pub const CODE_SEED: &[u8] = b"code";
pub const FORGE_STATE_SEED: &[u8] = b"forge_state";

/// The addresses `initialize` fixes for ever, written into the mainnet build (`--features mainnet`), so
/// that a wrong one cannot be passed by mistake: the official USDC mint, and the house program's house
/// address (which receives the fees) and its USDC fee account. Devnet and the tests use a test USDC mint
/// and other houses, so they build without the feature.
pub const MAINNET_USDC_MINT: Pubkey = pubkey!("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v");
/// The house program (`athanor_house`): its PDA ["house"] is the house, its PDA ["house_usdc"] the USDC fee account.
#[cfg(feature = "mainnet")]
pub const HOUSE_PROGRAM: Pubkey = pubkey!("wyuGAnM4uLh8TcXU2tMPmmZkBKSJJGGPkzXvge8Ffvs");
#[cfg(not(feature = "mainnet"))]
pub const HOUSE_PROGRAM: Pubkey = pubkey!("FB9DEcHNKVSBT1ep771qWA68wVcz2iW55pyznd8dbnHY");

pub fn house_program_pda(seed: &[u8]) -> Pubkey {
    Pubkey::find_program_address(&[seed], &HOUSE_PROGRAM).0
}

/// True when `initialize` gets the mainnet addresses (checked only in the mainnet build).
pub fn pinned(usdc_mint: &Pubkey, house: &Pubkey, house_usdc: &Pubkey) -> bool {
    *usdc_mint == MAINNET_USDC_MINT && *house == house_program_pda(b"house") && *house_usdc == house_program_pda(b"house_usdc")
}

#[program]
pub mod athanor {
    use super::*;

    /// Creates the curve (the INGOT mint, the USDC vault, the Forge fund, the house INGOT account,
    /// the custody account) and the starter's account with its automatic code, the first code anyone
    /// can enter with. Two addresses are fixed here for ever: `house`, which receives the house fees,
    /// and `starter`, the wallet that owns the start code (it may be the same address). The starter
    /// takes a code with a name afterwards like anyone (`set_name`): no special treatment. Only the
    /// program's upgrade authority can call it, and only once.
    ///
    /// It also writes the INGOT token's name, symbol and link to its image (`name`, `symbol`, `uri`),
    /// once and for ever: the metadata is immutable.
    pub fn initialize(ctx: Context<Initialize>, start_code: String, start_code_attempt: u8, name: String, symbol: String, uri: String) -> Result<()> {
        require!(metadata::valid(&name, &symbol, &uri), CurveError::InvalidMetadata);
        let now = Clock::get()?.unix_timestamp;
        let house = ctx.accounts.house.key();
        let starter = ctx.accounts.starter.key();
        require!(start_code == codes::auto_code(&starter.to_bytes(), start_code_attempt), CurveError::WrongCode);
        #[cfg(feature = "mainnet")]
        require!(pinned(&ctx.accounts.usdc_mint.key(), &house, &ctx.accounts.house_usdc.key()), CurveError::NotPinned);

        let c = &mut ctx.accounts.config;
        c.version = 3;
        c.bump = ctx.bumps.config;
        c.usdc_mint = ctx.accounts.usdc_mint.key();
        c.ingot_mint = ctx.accounts.ingot_mint.key();
        c.vault = ctx.accounts.vault.key();
        c.forge_fund = ctx.accounts.forge_fund.key();
        c.custody = ctx.accounts.custody.key();
        c.house = house;
        c.house_usdc = ctx.accounts.house_usdc.key();
        c.house_ingot = ctx.accounts.house_ingot.key();
        c.reserve = 0;
        c.burned_total = 0;
        c.custody_total = 0;
        c.started = now;
        c.starter = starter;
        c.house_owed = 0;

        let fs = &mut ctx.accounts.forge_state;
        fs.bump = ctx.bumps.forge_state;
        fs.t0 = now;
        fs.processed = forge::period_at(now);

        let u = &mut ctx.accounts.starter_user;
        u.owner = starter;
        u.referrer = None;
        u.created = now;
        u.bump = ctx.bumps.starter_user;
        u.code = start_code.clone();
        u.holdings = Holdings::new(now);

        ctx.accounts.start_code_account.owner = starter;
        ctx.accounts.start_code_account.bump = ctx.bumps.start_code_account;

        emit!(Initialized {
            usdc_mint: c.usdc_mint,
            ingot_mint: c.ingot_mint,
            vault: c.vault,
            forge_fund: c.forge_fund,
            house,
            starter,
            start_code,
        });

        // the token's name, symbol and image, signed by the config PDA (the mint's authority); immutable
        let bump = ctx.accounts.config.bump;
        let seeds: &[&[u8]] = &[CONFIG_SEED, &[bump]];
        metadata::create(
            &ctx.accounts.ingot_metadata.to_account_info(),
            &ctx.accounts.ingot_mint.to_account_info(),
            &ctx.accounts.config.to_account_info(),
            &ctx.accounts.payer.to_account_info(),
            &ctx.accounts.system_program.to_account_info(),
            &ctx.accounts.rent.to_account_info(),
            &ctx.accounts.token_metadata_program.to_account_info(),
            &name,
            &symbol,
            &uri,
            &[seeds],
        )?;
        Ok(())
    }

    /// Opens an account, entering with someone's code. The account gets its automatic code
    /// (`code`, derived from the address at `attempt`); the referrer is fixed forever.
    pub fn signup(ctx: Context<Signup>, referrer_code: String, code: String, attempt: u8) -> Result<()> {
        let _ = referrer_code;
        let now = Clock::get()?.unix_timestamp;
        let owner = ctx.accounts.owner.key();
        require!(code == codes::auto_code(&owner.to_bytes(), attempt), CurveError::WrongCode);
        let referrer = ctx.accounts.referrer_code_account.owner;
        let u = &mut ctx.accounts.user;
        u.owner = owner;
        u.referrer = Some(referrer);
        u.created = now;
        u.bump = ctx.bumps.user;
        u.code = code.clone();
        u.holdings = Holdings::new(now);
        ctx.accounts.code_account.owner = owner;
        ctx.accounts.code_account.bump = ctx.bumps.code_account;
        emit!(SignedUp { owner, referrer, code });
        Ok(())
    }

    /// Adds a code with a name, chosen whole by the owner: NAME-SUFFIX (a name of 3–12, a suffix of 3
    /// or 4, A–Z and 0–9, at most 16). The first to take a code has it; earlier codes keep working.
    pub fn set_name(ctx: Context<SetName>, code: String) -> Result<()> {
        let owner = ctx.accounts.owner.key();
        require!(codes::valid_code(&code), CurveError::InvalidName);
        ctx.accounts.code_account.owner = owner;
        ctx.accounts.code_account.bump = ctx.bumps.code_account;
        emit!(NameSet { owner, code });
        Ok(())
    }

    /// Adds a code without an ending (the name alone, 3–12, A–Z and 0–9), unique in all Athanor, for 20 USDC
    /// paid once (decided 2026-12-01). The USDC goes into the vault as a purchase on the curve, and all the INGOT
    /// it mints goes to the Forge, which pays it out at noon to locked INGOT: no code, no house, no burn on it.
    /// The first to take a code has it; it stays with this wallet for ever (code accounts are never closed, and a
    /// code cannot be moved). Earlier codes keep working. Only an account that entered with a code can take one.
    pub fn set_plain_name(ctx: Context<SetPlainName>, code: String) -> Result<()> {
        require!(codes::valid_plain(&code), CurveError::InvalidPlainName);
        let owner = ctx.accounts.owner.key();
        let price = rules::PLAIN_NAME_PRICE;
        let reserve_before = ctx.accounts.config.reserve;
        let issued = ctx.accounts.ingot_mint.supply.checked_add(ctx.accounts.config.burned_total).ok_or(CurveError::MathOverflow)?;
        let minted = curve::tokens_for_issued(reserve_before, price, issued).map_err(math)?;
        require!(minted > 0, CurveError::DustAmount);

        // the price into the vault, from the owner's own USDC
        token::transfer_checked(
            CpiContext::new(
                ctx.accounts.token_program.key(),
                TransferChecked {
                    from: ctx.accounts.owner_usdc.to_account_info(),
                    mint: ctx.accounts.usdc_mint.to_account_info(),
                    to: ctx.accounts.vault.to_account_info(),
                    authority: ctx.accounts.owner.to_account_info(),
                },
            ),
            price,
            DECIMALS,
        )?;
        // all it mints, to the Forge
        let bump = ctx.accounts.config.bump;
        mint_signed(&ctx.accounts.token_program, &ctx.accounts.ingot_mint, &ctx.accounts.forge_fund.to_account_info(), &ctx.accounts.config, minted, bump)?;
        let config = &mut ctx.accounts.config;
        config.reserve = reserve_before.checked_add(price).ok_or(CurveError::MathOverflow)?;

        ctx.accounts.code_account.owner = owner;
        ctx.accounts.code_account.bump = ctx.bumps.code_account;

        ctx.accounts.vault.reload()?;
        ctx.accounts.ingot_mint.reload()?;
        ctx.accounts.forge_fund.reload()?;
        check_curve(&ctx.accounts.config, &ctx.accounts.vault, &ctx.accounts.ingot_mint)?;
        check_forge(&ctx.accounts.forge_state, &ctx.accounts.forge_fund)?;

        emit!(NameSet { owner, code: code.clone() });
        emit!(PlainNameBought { owner, code, usdc: price, to_forge: minted, reserve_after: ctx.accounts.config.reserve });
        Ok(())
    }

    /// Buys INGOT with `usdc_in` micro-USDC.
    ///
    /// `interface_fee_bps` (0–200) is the fee of whoever built the transaction, paid by the buyer to
    /// `interface_usdc` before the curve. The buyer receives 88% of the emission and at least
    /// `min_ingot_out`, liquid (`lock_term` = 0) or locked in the 3, 6 or 12-month lot. The code that
    /// brought the buyer receives 2%: within its cap to claim, above it into today's pending bucket.
    pub fn buy(ctx: Context<Buy>,
        usdc_in: u64,
        min_ingot_out: u64,
        interface_fee_bps: u16,
        lock_term: u8,
    ) -> Result<()> {
        require!(usdc_in > 0, CurveError::ZeroAmount);
        require!(interface_fee_bps <= rules::MAX_INTERFACE_FEE_BPS, CurveError::InterfaceFeeTooHigh);
        let lot = if lock_term == 0 { None } else { Some(vesting::term_index(lock_term).ok_or(CurveError::InvalidTerm)?) };
        let now = Clock::get()?.unix_timestamp;
        let pages = Pages::from(ctx.remaining_accounts, ctx.program_id);
        // a lock changes a line: the past days of the Forge are shared out first
        if lot.is_some() {
            let balance = ctx.accounts.forge_fund.amount;
            emit_paid(forge::catch_up(&mut ctx.accounts.forge_state, &pages, now, balance)?);
        }

        let fee = rules::interface_fee(usdc_in, interface_fee_bps);
        let net = usdc_in - fee;
        let reserve_before = ctx.accounts.config.reserve;
        let issued = ctx.accounts.ingot_mint.supply.checked_add(ctx.accounts.config.burned_total).ok_or(CurveError::MathOverflow)?;
        let emitted = curve::tokens_for_issued(reserve_before, net, issued).map_err(math)?;
        let split = rules::split_buy(emitted);
        // the buyer must receive at least one micro-INGOT: an emission of one micro is all burned as dust, and a
        // purchase that gives the buyer nothing is refused, whatever minimum the transaction set
        require!(split.buyer > 0, CurveError::DustAmount);
        require!(split.buyer >= min_ingot_out, CurveError::SlippageExceeded);

        // the referrer's account must be the one this buyer entered with (none for the starter)
        match ctx.accounts.buyer_user.referrer {
            Some(r) => {
                let ru = ctx.accounts.referrer_user.as_ref().ok_or(CurveError::WrongReferrer)?;
                require_keys_eq!(ru.owner, r, CurveError::WrongReferrer);
            }
            None => require!(ctx.accounts.referrer_user.is_none(), CurveError::WrongReferrer),
        }

        let token_program = ctx.accounts.token_program.key();
        let bump = ctx.accounts.config.bump;
        let usdc_mint = ctx.accounts.usdc_mint.to_account_info();

        // 1. the interface fee, from the buyer, before the curve
        if fee > 0 {
            let iface = ctx.accounts.interface_usdc.as_ref().ok_or(CurveError::MissingInterfaceAccount)?;
            require_keys_neq!(iface.key(), ctx.accounts.vault.key(), CurveError::InvalidInterfaceAccount);
            token::transfer_checked(
                CpiContext::new(
                    token_program,
                    TransferChecked {
                        from: ctx.accounts.buyer_usdc.to_account_info(),
                        mint: usdc_mint.clone(),
                        to: iface.to_account_info(),
                        authority: ctx.accounts.buyer.to_account_info(),
                    },
                ),
                fee,
                DECIMALS,
            )?;
        }
        // 2. the rest into the vault
        token::transfer_checked(
            CpiContext::new(
                token_program,
                TransferChecked {
                    from: ctx.accounts.buyer_usdc.to_account_info(),
                    mint: usdc_mint,
                    to: ctx.accounts.vault.to_account_info(),
                    authority: ctx.accounts.buyer.to_account_info(),
                },
            ),
            net,
            DECIMALS,
        )?;

        // 3. the accounts, in the model's order: the buyer's time, the code's commission, the lock
        let expired_buyer = ctx.accounts.buyer_user.holdings.touch(now).map_err(vest)?;
        emit_expired(ctx.accounts.buyer.key(), expired_buyer);
        let mut expired = expired_buyer;
        let mut to_forge = split.forge;
        let (mut paid, mut over) = (0u64, 0u64);
        let mut to_custody = 0u64;
        match ctx.accounts.referrer_user.as_mut() {
            Some(ru) => {
                let expired_ref = ru.holdings.touch(now).map_err(vest)?;
                emit_expired(ru.owner, expired_ref);
                expired += expired_ref;
                let (p, o) = ru.holdings.add_commission(split.affiliate, now).map_err(vest)?;
                paid = p;
                over = o;
                to_custody += split.affiliate;
            }
            None => to_forge += split.affiliate, // the starter has no referrer: the code's share goes to the Forge
        }
        let mut released = 0u64;
        if let Some(i) = lot {
            let (fs, bu) = (&mut ctx.accounts.forge_state, &mut ctx.accounts.buyer_user);
            forge::settle(fs, &pages, &mut bu.forge, i)?;
            forge::unline(fs, &pages, &mut bu.forge, i)?;
            released = bu.holdings.lock_own(i, now, split.buyer).map_err(vest)?;
            let lot_now = bu.holdings.lots[i];
            forge::rebuild(fs, &pages, &mut bu.forge, &lot_now, i, now)?;
            to_custody += split.buyer;
        }

        // 4. the tokens: mint the shares (the burned 1% and the dust are never minted), expired buckets to the Forge
        let buyer_dest = if lot.is_some() { ctx.accounts.custody.to_account_info() } else { ctx.accounts.buyer_ingot.to_account_info() };
        let buyer_amount = split.buyer;
        let mints = [
            (buyer_dest, buyer_amount),
            (ctx.accounts.forge_fund.to_account_info(), to_forge),
            (ctx.accounts.house_ingot.to_account_info(), split.house),
            (ctx.accounts.custody.to_account_info(), if ctx.accounts.referrer_user.is_some() { split.affiliate } else { 0 }),
        ];
        for (to, amount) in mints {
            if amount > 0 {
                mint_signed(&ctx.accounts.token_program, &ctx.accounts.ingot_mint, &to, &ctx.accounts.config, amount, bump)?;
            }
        }
        if expired > 0 {
            transfer_signed(&ctx.accounts.token_program, &ctx.accounts.custody, &ctx.accounts.ingot_mint, &ctx.accounts.forge_fund.to_account_info(), &ctx.accounts.config, expired, bump)?;
        }

        // 5. the state
        let config = &mut ctx.accounts.config;
        config.reserve = reserve_before.checked_add(net).ok_or(CurveError::MathOverflow)?;
        config.burned_total = config.burned_total.checked_add(split.burn).ok_or(CurveError::MathOverflow)?;
        config.custody_total = config
            .custody_total
            .checked_add(to_custody)
            .and_then(|x| x.checked_sub(expired))
            .ok_or(CurveError::MathOverflow)?;

        // 6. the invariants
        ctx.accounts.vault.reload()?;
        ctx.accounts.ingot_mint.reload()?;
        ctx.accounts.custody.reload()?;
        ctx.accounts.forge_fund.reload()?;
        check_invariants(&ctx.accounts.config, &ctx.accounts.vault, &ctx.accounts.ingot_mint, &ctx.accounts.custody)?;
        check_forge(&ctx.accounts.forge_state, &ctx.accounts.forge_fund)?;

        emit!(Bought {
            buyer: ctx.accounts.buyer.key(),
            usdc_in,
            interface_fee: fee,
            interface: if fee > 0 { ctx.accounts.interface_usdc.as_ref().map(|a| a.key()) } else { None },
            usdc_to_vault: net,
            emitted,
            to_buyer: split.buyer,
            lock_term,
            to_forge,
            to_house: split.house,
            burned: split.burn,
            referrer: ctx.accounts.buyer_user.referrer,
            commission_paid: paid,
            commission_pending: over,
            released,
            reserve_after: ctx.accounts.config.reserve,
        });
        let _ = token_program;
        Ok(())
    }

    /// Sells `ingot_in` micro-INGOT on the curve (open to anyone holding INGOT).
    ///
    /// 1% is burned, 3% goes to the Forge, the rest walks the curve down. The house takes 1% of the
    /// gross USDC payout; the seller receives the rest and at least `min_usdc_out`. The house's 1%
    /// stays in the vault, counted in `house_owed`, until `pay_house` moves it: a sale never depends
    /// on the house's USDC account (if that account were ever frozen, sales would go on).
    pub fn sell(ctx: Context<Sell>, ingot_in: u64, min_usdc_out: u64) -> Result<()> {
        require!(ingot_in > 0, CurveError::ZeroAmount);
        let split = rules::split_sell(ingot_in);
        let reserve_before = ctx.accounts.config.reserve;
        let issued = ctx.accounts.ingot_mint.supply.checked_add(ctx.accounts.config.burned_total).ok_or(CurveError::MathOverflow)?;
        let gross = curve::usdc_for_issued(reserve_before, split.down, issued).map_err(math)?;
        let house = rules::sell_house_fee(gross);
        let to_seller = gross - house;
        require!(to_seller >= min_usdc_out, CurveError::SlippageExceeded);
        let token_program = ctx.accounts.token_program.key();

        // 1. the INGOT: the 1% burn and the part that walks the curve down are destroyed
        token::burn(
            CpiContext::new(
                token_program,
                Burn {
                    mint: ctx.accounts.ingot_mint.to_account_info(),
                    from: ctx.accounts.seller_ingot.to_account_info(),
                    authority: ctx.accounts.seller.to_account_info(),
                },
            ),
            split.burn + split.down,
        )?;
        if split.forge > 0 {
            token::transfer_checked(
                CpiContext::new(
                    token_program,
                    TransferChecked {
                        from: ctx.accounts.seller_ingot.to_account_info(),
                        mint: ctx.accounts.ingot_mint.to_account_info(),
                        to: ctx.accounts.forge_fund.to_account_info(),
                        authority: ctx.accounts.seller.to_account_info(),
                    },
                ),
                split.forge,
                DECIMALS,
            )?;
        }

        // 2. the seller's USDC, out of the vault, signed by the config PDA; the house's 1% stays in it
        let bump = ctx.accounts.config.bump;
        let seeds: &[&[u8]] = &[CONFIG_SEED, &[bump]];
        if to_seller > 0 {
            token::transfer_checked(
                CpiContext::new_with_signer(
                    token_program,
                    TransferChecked {
                        from: ctx.accounts.vault.to_account_info(),
                        mint: ctx.accounts.usdc_mint.to_account_info(),
                        to: ctx.accounts.seller_usdc.to_account_info(),
                        authority: ctx.accounts.config.to_account_info(),
                    },
                    &[seeds],
                ),
                to_seller,
                DECIMALS,
            )?;
        }

        // 3. the state and the invariants
        let config = &mut ctx.accounts.config;
        config.reserve = reserve_before.checked_sub(gross).ok_or(CurveError::MathOverflow)?;
        config.burned_total = config.burned_total.checked_add(split.burn).ok_or(CurveError::MathOverflow)?;
        config.house_owed = config.house_owed.checked_add(house).ok_or(CurveError::MathOverflow)?;
        ctx.accounts.vault.reload()?;
        ctx.accounts.ingot_mint.reload()?;
        check_curve(&ctx.accounts.config, &ctx.accounts.vault, &ctx.accounts.ingot_mint)?;

        emit!(Sold {
            seller: ctx.accounts.seller.key(),
            ingot_in,
            burned: split.burn,
            to_forge: split.forge,
            walked_down: split.down,
            usdc_gross: gross,
            to_house: house,
            to_seller,
            reserve_after: ctx.accounts.config.reserve,
        });
        Ok(())
    }

    /// Anyone (the house's bot, or the house's claim): moves what the vault holds for the house,
    /// `house_owed`, to the house's USDC account fixed at initialization. Exactly that amount, only
    /// to that account.
    pub fn pay_house(ctx: Context<PayHouse>) -> Result<()> {
        let amount = ctx.accounts.config.house_owed;
        if amount > 0 {
            let bump = ctx.accounts.config.bump;
            let seeds: &[&[u8]] = &[CONFIG_SEED, &[bump]];
            token::transfer_checked(
                CpiContext::new_with_signer(
                    ctx.accounts.token_program.key(),
                    TransferChecked {
                        from: ctx.accounts.vault.to_account_info(),
                        mint: ctx.accounts.usdc_mint.to_account_info(),
                        to: ctx.accounts.house_usdc.to_account_info(),
                        authority: ctx.accounts.config.to_account_info(),
                    },
                    &[seeds],
                ),
                amount,
                DECIMALS,
            )?;
            ctx.accounts.config.house_owed = 0;
        }
        ctx.accounts.vault.reload()?;
        check_curve(&ctx.accounts.config, &ctx.accounts.vault, &ctx.accounts.ingot_mint)?;
        emit!(HousePaid { amount });
        Ok(())
    }

    /// Locks `amount` liquid INGOT in the `term`-month lot. Raises the cap and releases pending buckets.
    pub fn lock(ctx: Context<UserOp>, term: u8, amount: u64) -> Result<()> {
        require!(amount > 0, CurveError::ZeroAmount);
        let i = vesting::term_index(term).ok_or(CurveError::InvalidTerm)?;
        let now = Clock::get()?.unix_timestamp;
        let pages = Pages::from(ctx.remaining_accounts, ctx.program_id);
        let a = ctx.accounts;
        a.catch_up(&pages, now)?;
        let expired = a.user.holdings.touch(now).map_err(vest)?;
        token::transfer_checked(
            CpiContext::new(
                a.token_program.key(),
                TransferChecked {
                    from: a.owner_ingot.to_account_info(),
                    mint: a.ingot_mint.to_account_info(),
                    to: a.custody.to_account_info(),
                    authority: a.owner.to_account_info(),
                },
            ),
            amount,
            DECIMALS,
        )?;
        a.relined_start(&pages, i)?;
        let released = a.user.holdings.lock_own(i, now, amount).map_err(vest)?;
        a.relined_end(&pages, i, now)?;
        a.settle(expired, amount, 0)?;
        emit!(Locked { owner: a.owner.key(), term, amount, released, lot_after: a.user.holdings.lots[i].locked });
        Ok(())
    }

    /// Claims everything unlocked: to the wallet (`lock_into` = 0) or into the 3, 6 or 12-month lot.
    pub fn claim_unlocked(ctx: Context<UserOp>, lock_into: u8) -> Result<()> {
        let now = Clock::get()?.unix_timestamp;
        let pages = Pages::from(ctx.remaining_accounts, ctx.program_id);
        let a = ctx.accounts;
        let into = if lock_into == 0 { None } else { Some(vesting::term_index(lock_into).ok_or(CurveError::InvalidTerm)?) };
        if into.is_some() {
            a.catch_up(&pages, now)?;
        }
        let expired = a.user.holdings.touch(now).map_err(vest)?;
        let amount = a.user.holdings.unlocked;
        a.user.holdings.unlocked = 0;
        let mut out = 0;
        let mut released = 0;
        match into {
            None => out = amount,
            Some(i) => {
                a.relined_start(&pages, i)?;
                if amount > 0 {
                    released = a.user.holdings.lock_own(i, now, amount).map_err(vest)?;
                }
                a.relined_end(&pages, i, now)?;
            }
        }
        a.settle(expired, 0, out)?;
        emit!(UnlockedClaimed { owner: a.owner.key(), amount, lock_into, released });
        Ok(())
    }

    /// Takes `amount` out of the `term`-month lot early: 80% to the wallet, 10% burned, 10% to the Forge.
    pub fn exit_early(ctx: Context<UserOp>, term: u8, amount: u64) -> Result<()> {
        let i = vesting::term_index(term).ok_or(CurveError::InvalidTerm)?;
        let now = Clock::get()?.unix_timestamp;
        let pages = Pages::from(ctx.remaining_accounts, ctx.program_id);
        let a = ctx.accounts;
        a.catch_up(&pages, now)?;
        let expired = a.user.holdings.touch(now).map_err(vest)?;
        a.relined_start(&pages, i)?;
        let (u, x) = a.user.holdings.lots[i].exit(i, now, amount).map_err(vest)?;
        a.user.holdings.unlocked += u;
        a.relined_end(&pages, i, now)?;
        let bump = a.config.bump;
        if x.burn > 0 {
            let seeds: &[&[u8]] = &[CONFIG_SEED, &[bump]];
            token::burn(
                CpiContext::new_with_signer(
                    a.token_program.key(),
                    Burn { mint: a.ingot_mint.to_account_info(), from: a.custody.to_account_info(), authority: a.config.to_account_info() },
                    &[seeds],
                ),
                x.burn,
            )?;
        }
        if x.forge > 0 {
            transfer_signed(&a.token_program, &a.custody, &a.ingot_mint, &a.forge_fund.to_account_info(), &a.config, x.forge, bump)?;
        }
        a.config.burned_total = a.config.burned_total.checked_add(x.burn).ok_or(CurveError::MathOverflow)?;
        a.config.custody_total = a.config.custody_total.checked_sub(x.burn + x.forge).ok_or(CurveError::MathOverflow)?;
        a.settle(expired, 0, x.out)?;
        // what came out (at most what was still locked)
        let amount = x.out + x.burn + x.forge;
        emit!(ExitedEarly { owner: a.owner.key(), term, amount, to_wallet: x.out, burned: x.burn, to_forge: x.forge });
        Ok(())
    }

    /// Auto-renew on a lot. On: it stays at its full term and nothing unlocks. Off: linear unlocking
    /// starts from the full term.
    pub fn set_auto_renew(ctx: Context<UserOp>, term: u8, on: bool) -> Result<()> {
        let i = vesting::term_index(term).ok_or(CurveError::InvalidTerm)?;
        let now = Clock::get()?.unix_timestamp;
        let pages = Pages::from(ctx.remaining_accounts, ctx.program_id);
        let a = ctx.accounts;
        a.catch_up(&pages, now)?;
        let expired = a.user.holdings.touch(now).map_err(vest)?;
        a.relined_start(&pages, i)?;
        let u = a.user.holdings.lots[i].set_auto_renew(i, now, on).map_err(vest)?;
        a.user.holdings.unlocked += u;
        a.relined_end(&pages, i, now)?;
        a.settle(expired, 0, 0)?;
        emit!(AutoRenewSet { owner: a.owner.key(), term, on });
        Ok(())
    }

    /// Claims the commission received within the cap, to the wallet.
    pub fn claim_commission(mut ctx: Context<UserOp>) -> Result<()> {
        let now = Clock::get()?.unix_timestamp;
        let a = &mut ctx.accounts;
        let expired = a.user.holdings.touch(now).map_err(vest)?;
        let amount = a.user.holdings.claimable;
        a.user.holdings.claimable = 0;
        a.settle(expired, 0, amount)?;
        emit!(CommissionClaimed { owner: a.owner.key(), amount });
        Ok(())
    }

    /// Claims what the account received from the Forge: to the wallet (`lock_into` = 0) or into the
    /// 3, 6 or 12-month lot (a lock of one's own: it raises the cap and releases pending buckets).
    pub fn claim_forge(ctx: Context<UserOp>, lock_into: u8) -> Result<()> {
        let now = Clock::get()?.unix_timestamp;
        let pages = Pages::from(ctx.remaining_accounts, ctx.program_id);
        let a = ctx.accounts;
        let into = if lock_into == 0 { None } else { Some(vesting::term_index(lock_into).ok_or(CurveError::InvalidTerm)?) };
        a.catch_up(&pages, now)?;
        let expired = a.user.holdings.touch(now).map_err(vest)?;
        let (amount, released) = claim_forge_core(&mut a.forge_state, &pages, &mut a.user, into, now)?;
        let bump = a.config.bump;
        let dest = if into.is_none() { a.owner_ingot.to_account_info() } else { a.custody.to_account_info() };
        if amount > 0 {
            transfer_signed(&a.token_program, &a.forge_fund, &a.ingot_mint, &dest, &a.config, amount, bump)?;
        }
        a.settle(expired, if into.is_some() { amount } else { 0 }, 0)?;
        emit!(ForgeClaimed { owner: a.owner.key(), amount, lock_into, released });
        Ok(())
    }

    /// The account's switch: Forge rewards go into the 3, 6 or 12-month lot whenever anyone calls
    /// `compound` (0 = off: they wait to be claimed).
    pub fn set_auto_lock(ctx: Context<SetAutoLock>, term: u8) -> Result<()> {
        require!(term == 0 || vesting::term_index(term).is_some(), CurveError::InvalidTerm);
        ctx.accounts.user.forge.auto_lock = term;
        emit!(AutoLockSet { owner: ctx.accounts.owner.key(), term });
        Ok(())
    }

    /// Anyone (the house's bot): for an account whose owner turned auto-lock on, locks what it
    /// received from the Forge into the chosen lot. Moves nothing anywhere else.
    pub fn compound(ctx: Context<Compound>) -> Result<()> {
        let now = Clock::get()?.unix_timestamp;
        let pages = Pages::from(ctx.remaining_accounts, ctx.program_id);
        let a = ctx.accounts;
        let term = a.user.forge.auto_lock;
        require!(term != 0, CurveError::AutoLockOff);
        let i = vesting::term_index(term).ok_or(CurveError::InvalidTerm)?;
        emit_paid(forge::catch_up(&mut a.forge_state, &pages, now, a.forge_fund.amount)?);
        let expired = a.user.holdings.touch(now).map_err(vest)?;
        emit_expired(a.user.owner, expired);
        let (amount, released) = claim_forge_core(&mut a.forge_state, &pages, &mut a.user, Some(i), now)?;
        let bump = a.config.bump;
        if amount > 0 {
            transfer_signed(&a.token_program, &a.forge_fund, &a.ingot_mint, &a.custody.to_account_info(), &a.config, amount, bump)?;
        }
        if expired > 0 {
            transfer_signed(&a.token_program, &a.custody, &a.ingot_mint, &a.forge_fund.to_account_info(), &a.config, expired, bump)?;
        }
        a.config.custody_total = a
            .config
            .custody_total
            .checked_add(amount)
            .and_then(|x| x.checked_sub(expired))
            .ok_or(CurveError::MathOverflow)?;
        a.custody.reload()?;
        a.forge_fund.reload()?;
        require!(a.custody.amount >= a.config.custody_total, CurveError::CustodyMismatch);
        check_forge(&a.forge_state, &a.forge_fund)?;
        emit!(ForgeClaimed { owner: a.user.owner, amount, lock_into: term, released });
        Ok(())
    }

    /// Anyone (the house's bot, daily): shares out the past days of the Forge, at most `max_days`.
    pub fn distribute(ctx: Context<Distribute>, max_days: u8) -> Result<()> {
        let now = Clock::get()?.unix_timestamp;
        let pages = Pages::from(ctx.remaining_accounts, ctx.program_id);
        let balance = ctx.accounts.forge_fund.amount;
        emit_paid(forge::distribute(&mut ctx.accounts.forge_state, &pages, now, balance, i64::from(max_days))?);
        check_forge(&ctx.accounts.forge_state, &ctx.accounts.forge_fund)?;
        Ok(())
    }

    /// Anyone: opens the Forge's page `index` (64 days: index · 64 … index · 64 + 63). Pages are
    /// never closed; the house opens them ahead of time.
    pub fn open_page(ctx: Context<OpenPage>, index: u64) -> Result<()> {
        use anchor_lang::system_program::{allocate, assign, create_account, transfer, Allocate, Assign, CreateAccount, Transfer};
        let page = &ctx.accounts.page;
        let idx = index.to_le_bytes();
        let bump = [ctx.bumps.page];
        let seeds: &[&[u8]] = &[forge::PAGE_SEED, &idx, &bump];
        let need = Rent::get()?.minimum_balance(forge::PAGE_SPACE);
        let have = page.lamports();
        let sys = ctx.accounts.system_program.key();
        if have == 0 {
            create_account(
                CpiContext::new_with_signer(sys, CreateAccount { from: ctx.accounts.payer.to_account_info(), to: page.to_account_info() }, &[seeds]),
                need,
                forge::PAGE_SPACE as u64,
                ctx.program_id,
            )?;
        } else {
            // Someone sent lamports to the page's address before it was opened: the System program
            // refuses `create_account` on an address that holds lamports, which would leave the page
            // closed for ever. Top it up, then allocate and assign it (only this program can sign for
            // the PDA, so nobody else can have done that).
            require!(page.owner == &anchor_lang::system_program::ID && page.data_is_empty(), CurveError::PageAlreadyOpen);
            if have < need {
                transfer(CpiContext::new(sys, Transfer { from: ctx.accounts.payer.to_account_info(), to: page.to_account_info() }), need - have)?;
            }
            allocate(CpiContext::new_with_signer(sys, Allocate { account_to_allocate: page.to_account_info() }, &[seeds]), forge::PAGE_SPACE as u64)?;
            assign(CpiContext::new_with_signer(sys, Assign { account_to_assign: page.to_account_info() }, &[seeds]), ctx.program_id)?;
        }
        let mut d = page.try_borrow_mut_data()?;
        d[..8].copy_from_slice(&forge::PAGE_DISC);
        d[8..16].copy_from_slice(&index.to_le_bytes());
        Ok(())
    }

    /// Anyone can apply time to any account: unlocking, and pending buckets past their 72 hours
    /// going to the Forge. Changes nothing else.
    pub fn expire(ctx: Context<Expire>) -> Result<()> {
        let now = Clock::get()?.unix_timestamp;
        let expired = ctx.accounts.user.holdings.touch(now).map_err(vest)?;
        let bump = ctx.accounts.config.bump;
        if expired > 0 {
            transfer_signed(&ctx.accounts.token_program, &ctx.accounts.custody, &ctx.accounts.ingot_mint, &ctx.accounts.forge_fund.to_account_info(), &ctx.accounts.config, expired, bump)?;
            ctx.accounts.config.custody_total = ctx.accounts.config.custody_total.checked_sub(expired).ok_or(CurveError::MathOverflow)?;
        }
        ctx.accounts.custody.reload()?;
        require!(ctx.accounts.custody.amount >= ctx.accounts.config.custody_total, CurveError::CustodyMismatch);
        emit!(BucketsExpired { owner: ctx.accounts.user.owner, amount: expired });
        Ok(())
    }
}

// ------------------------------------------------------------------------------- helpers

fn math(_: curve::MathError) -> Error {
    error!(CurveError::MathOverflow)
}

fn vest(e: VestError) -> Error {
    match e {
        VestError::TimeBackwards => error!(CurveError::TimeBackwards),
        VestError::NotLocked => error!(CurveError::NotEnoughLocked),
        VestError::TooManyBuckets => error!(CurveError::TooManyBuckets),
        VestError::Overflow => error!(CurveError::MathOverflow),
    }
}

fn emit_paid(paid: Vec<forge::Paid>) {
    for p in paid {
        emit!(ForgeDistributed { period: p.period, amount: p.amount, total_weight: p.total_weight });
    }
}

/// Pending buckets that expired into the Forge, whichever instruction applied the time.
fn emit_expired(owner: Pubkey, amount: u64) {
    if amount > 0 {
        emit!(BucketsExpired { owner, amount });
    }
}

/// The Forge holds at least what it shared out and has not paid yet.
fn check_forge(fs: &ForgeState, forge_fund: &TokenAccount) -> Result<()> {
    require!(forge_fund.amount >= fs.owed(), CurveError::ForgeBelowOwed);
    Ok(())
}

/// Counts every line of the account, then takes all it received from the Forge: to the wallet
/// (`into` = None) or into lot `into`. Returns (amount, released buckets). The caller moves the tokens.
fn claim_forge_core(fs: &mut ForgeState, pages: &Pages, user: &mut UserAccount, into: Option<usize>, now: i64) -> Result<(u64, u64)> {
    for t in 0..3 {
        forge::settle(fs, pages, &mut user.forge, t)?;
    }
    let amount = user.forge.claimable;
    user.forge.claimable = 0;
    fs.claimed = fs.claimed.checked_add(amount).ok_or(CurveError::MathOverflow)?;
    let mut released = 0;
    if let Some(i) = into {
        forge::settle(fs, pages, &mut user.forge, i)?;
        forge::unline(fs, pages, &mut user.forge, i)?;
        released = user.holdings.lock_own(i, now, amount).map_err(vest)?;
        let lot = user.holdings.lots[i];
        forge::rebuild(fs, pages, &mut user.forge, &lot, i, now)?;
    }
    Ok((amount, released))
}

fn mint_signed<'info>(
    token_program: &Program<'info, Token>,
    mint: &Account<'info, Mint>,
    to: &AccountInfo<'info>,
    config: &Account<'info, Config>,
    amount: u64,
    bump: u8,
) -> Result<()> {
    let seeds: &[&[u8]] = &[CONFIG_SEED, &[bump]];
    token::mint_to(
        CpiContext::new_with_signer(
            token_program.key(),
            MintTo { mint: mint.to_account_info(), to: to.clone(), authority: config.to_account_info() },
            &[seeds],
        ),
        amount,
    )
}

fn transfer_signed<'info>(
    token_program: &Program<'info, Token>,
    from: &Account<'info, TokenAccount>,
    mint: &Account<'info, Mint>,
    to: &AccountInfo<'info>,
    config: &Account<'info, Config>,
    amount: u64,
    bump: u8,
) -> Result<()> {
    let seeds: &[&[u8]] = &[CONFIG_SEED, &[bump]];
    token::transfer_checked(
        CpiContext::new_with_signer(
            token_program.key(),
            TransferChecked { from: from.to_account_info(), mint: mint.to_account_info(), to: to.clone(), authority: config.to_account_info() },
            &[seeds],
        ),
        amount,
        DECIMALS,
    )
}

/// The curve's invariants (SPEC §10).
fn check_curve(config: &Config, vault: &TokenAccount, mint: &Mint) -> Result<()> {
    // The vault holds at least the curve's reserve plus what it keeps for the house (more only if
    // someone sent USDC to it directly).
    let held = config.reserve.checked_add(config.house_owed).ok_or(CurveError::MathOverflow)?;
    require!(vault.amount >= held, CurveError::VaultBelowReserve);
    // The reserve never falls below what the curve owes for every INGOT ever issued, alive or burned
    // (burned INGOT stays counted on the curve and its USDC stays in the vault).
    let issued = mint.supply.checked_add(config.burned_total).ok_or(CurveError::MathOverflow)?;
    let owed = curve::reserve_down(issued).map_err(math)?;
    require!(config.reserve >= owed, CurveError::ReserveBelowOwed);
    Ok(())
}

fn check_invariants(config: &Config, vault: &TokenAccount, mint: &Mint, custody: &TokenAccount) -> Result<()> {
    check_curve(config, vault, mint)?;
    // The custody account holds at least what the accounts are owed (lots, unlocked, pending, claimable).
    // At least, not exactly: anyone can send INGOT to a token account, and a gift must not stop anything.
    require!(custody.amount >= config.custody_total, CurveError::CustodyMismatch);
    Ok(())
}

impl<'info> UserOp<'info> {
    /// Shares out the past days of the Forge (before a line changes).
    fn catch_up(&mut self, pages: &Pages, now: i64) -> Result<()> {
        let balance = self.forge_fund.amount;
        emit_paid(forge::catch_up(&mut self.forge_state, pages, now, balance)?);
        Ok(())
    }

    /// Before lot `i` changes: counts its line and takes it out of the totals.
    fn relined_start(&mut self, pages: &Pages, i: usize) -> Result<()> {
        forge::settle(&self.forge_state, pages, &mut self.user.forge, i)?;
        forge::unline(&mut self.forge_state, pages, &mut self.user.forge, i)
    }

    /// After lot `i` changed: its new line.
    fn relined_end(&mut self, pages: &Pages, i: usize, now: i64) -> Result<()> {
        let lot = self.user.holdings.lots[i];
        forge::rebuild(&mut self.forge_state, pages, &mut self.user.forge, &lot, i, now)
    }

    /// Moves expired buckets to the Forge, `out` from custody to the owner's wallet, books what came
    /// in, and checks the custody invariant.
    fn settle(&mut self, expired: u64, came_in: u64, out: u64) -> Result<()> {
        emit_expired(self.user.owner, expired);
        let bump = self.config.bump;
        if expired > 0 {
            transfer_signed(&self.token_program, &self.custody, &self.ingot_mint, &self.forge_fund.to_account_info(), &self.config, expired, bump)?;
        }
        if out > 0 {
            transfer_signed(&self.token_program, &self.custody, &self.ingot_mint, &self.owner_ingot.to_account_info(), &self.config, out, bump)?;
        }
        self.config.custody_total = self
            .config
            .custody_total
            .checked_add(came_in)
            .and_then(|x| x.checked_sub(expired))
            .and_then(|x| x.checked_sub(out))
            .ok_or(CurveError::MathOverflow)?;
        self.custody.reload()?;
        self.forge_fund.reload()?;
        require!(self.custody.amount >= self.config.custody_total, CurveError::CustodyMismatch);
        check_forge(&self.forge_state, &self.forge_fund)?;
        Ok(())
    }
}

// ------------------------------------------------------------------------------------- state

#[account]
#[derive(InitSpace)]
pub struct Config {
    pub version: u8,
    pub bump: u8,
    pub usdc_mint: Pubkey,
    pub ingot_mint: Pubkey,
    /// USDC vault of the curve (PDA token account, authority: this config).
    pub vault: Pubkey,
    /// The Forge fund in INGOT (PDA token account, authority: this config). Paid out from stage 5.
    pub forge_fund: Pubkey,
    /// INGOT held for the accounts: lots, unlocked, pending buckets, commission to claim.
    pub custody: Pubkey,
    /// Owner of the house fee accounts (the house shares' PDA, or a wallet).
    pub house: Pubkey,
    /// Receives 1% of every sale's USDC payout (through `pay_house`).
    pub house_usdc: Pubkey,
    /// Receives 1% of every purchase's INGOT.
    pub house_ingot: Pubkey,
    /// The curve's reserve R in micro-USDC: the only primary state of the curve.
    pub reserve: u64,
    /// INGOT burned by the rules (1% of purchases and sales, 10% of early exits, dust).
    pub burned_total: u64,
    /// What the custody account must hold.
    pub custody_total: u64,
    /// When the curve was initialized (unix seconds).
    pub started: i64,
    /// The wallet that owns the start code (the first code anyone can enter with).
    pub starter: Pubkey,
    /// The house's 1% of sales, held in the vault until `pay_house` moves it.
    pub house_owed: u64,
}

/// One per wallet (PDA ["user", owner]). Created by `signup`; the starter's by `initialize`.
#[account]
#[derive(InitSpace)]
pub struct UserAccount {
    pub owner: Pubkey,
    /// Who brought this account; fixed forever. None only for the starter.
    pub referrer: Option<Pubkey>,
    pub created: i64,
    pub bump: u8,
    /// The automatic code.
    #[max_len(16)]
    pub code: String,
    pub holdings: Holdings,
    /// The lots' lines in the Forge and what the account received from it.
    pub forge: ForgeAccount,
}

/// One per code (PDA ["code", CODE]): the automatic codes and the names. Never closed.
#[account]
#[derive(InitSpace)]
pub struct CodeAccount {
    pub owner: Pubkey,
    pub bump: u8,
}

// ---------------------------------------------------------------------------------- accounts

#[derive(Accounts)]
#[instruction(start_code: String, start_code_attempt: u8)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,

    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ CurveError::NotUpgradeAuthority)]
    pub program: Program<'info, program::Athanor>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ CurveError::NotUpgradeAuthority)]
    pub program_data: Box<Account<'info, ProgramData>>,

    #[account(init, payer = payer, space = 8 + Config::INIT_SPACE, seeds = [CONFIG_SEED], bump)]
    pub config: Box<Account<'info, Config>>,

    #[account(constraint = usdc_mint.decimals == DECIMALS @ CurveError::WrongDecimals)]
    pub usdc_mint: Box<Account<'info, Mint>>,

    #[account(init, payer = payer, seeds = [MINT_SEED], bump, mint::decimals = DECIMALS, mint::authority = config)]
    pub ingot_mint: Box<Account<'info, Mint>>,

    #[account(init, payer = payer, seeds = [VAULT_SEED], bump, token::mint = usdc_mint, token::authority = config)]
    pub vault: Box<Account<'info, TokenAccount>>,

    #[account(init, payer = payer, seeds = [FORGE_SEED], bump, token::mint = ingot_mint, token::authority = config)]
    pub forge_fund: Box<Account<'info, TokenAccount>>,

    #[account(init, payer = payer, seeds = [CUSTODY_SEED], bump, token::mint = ingot_mint, token::authority = config)]
    pub custody: Box<Account<'info, TokenAccount>>,

    #[account(init, payer = payer, space = 8 + ForgeState::INIT_SPACE, seeds = [FORGE_STATE_SEED], bump)]
    pub forge_state: Box<Account<'info, ForgeState>>,

    /// CHECK: the house. Only its address is used: it owns the house fee accounts.
    pub house: UncheckedAccount<'info>,

    #[account(token::mint = usdc_mint, token::authority = house)]
    pub house_usdc: Box<Account<'info, TokenAccount>>,

    #[account(init, payer = payer, seeds = [HOUSE_INGOT_SEED], bump, token::mint = ingot_mint, token::authority = house)]
    pub house_ingot: Box<Account<'info, TokenAccount>>,

    /// CHECK: the wallet that owns the start code. Only its address is used.
    pub starter: UncheckedAccount<'info>,

    #[account(init, payer = payer, space = 8 + UserAccount::INIT_SPACE, seeds = [USER_SEED, starter.key().as_ref()], bump)]
    pub starter_user: Box<Account<'info, UserAccount>>,

    #[account(init, payer = payer, space = 8 + CodeAccount::INIT_SPACE, seeds = [CODE_SEED, start_code.as_bytes()], bump)]
    pub start_code_account: Box<Account<'info, CodeAccount>>,

    /// CHECK: INGOT's metadata account (Metaplex), created by the Token Metadata program; checked by address.
    #[account(mut, address = metadata::metadata_pda(&ingot_mint.key()))]
    pub ingot_metadata: UncheckedAccount<'info>,
    /// CHECK: the Token Metadata program, checked by address.
    #[account(address = metadata::TOKEN_METADATA_PROGRAM)]
    pub token_metadata_program: UncheckedAccount<'info>,
    pub rent: Sysvar<'info, Rent>,

    pub token_program: Program<'info, Token>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
#[instruction(referrer_code: String, code: String, attempt: u8)]
pub struct Signup<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,

    #[account(seeds = [CODE_SEED, referrer_code.as_bytes()], bump = referrer_code_account.bump)]
    pub referrer_code_account: Box<Account<'info, CodeAccount>>,

    #[account(init, payer = owner, space = 8 + UserAccount::INIT_SPACE, seeds = [USER_SEED, owner.key().as_ref()], bump)]
    pub user: Box<Account<'info, UserAccount>>,

    #[account(init, payer = owner, space = 8 + CodeAccount::INIT_SPACE, seeds = [CODE_SEED, code.as_bytes()], bump)]
    pub code_account: Box<Account<'info, CodeAccount>>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
#[instruction(code: String)]
pub struct SetName<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,

    #[account(seeds = [USER_SEED, owner.key().as_ref()], bump = user.bump)]
    pub user: Box<Account<'info, UserAccount>>,

    #[account(init, payer = owner, space = 8 + CodeAccount::INIT_SPACE, seeds = [CODE_SEED, code.as_bytes()], bump)]
    pub code_account: Box<Account<'info, CodeAccount>>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
#[instruction(code: String)]
pub struct SetPlainName<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,

    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Box<Account<'info, Config>>,
    #[account(address = config.usdc_mint)]
    pub usdc_mint: Box<Account<'info, Mint>>,
    #[account(mut, address = config.ingot_mint)]
    pub ingot_mint: Box<Account<'info, Mint>>,
    #[account(mut, address = config.vault)]
    pub vault: Box<Account<'info, TokenAccount>>,
    #[account(mut, address = config.forge_fund)]
    pub forge_fund: Box<Account<'info, TokenAccount>>,
    #[account(seeds = [FORGE_STATE_SEED], bump = forge_state.bump)]
    pub forge_state: Box<Account<'info, ForgeState>>,

    /// Only accounts that entered with a code can take a code without an ending.
    #[account(seeds = [USER_SEED, owner.key().as_ref()], bump = user.bump)]
    pub user: Box<Account<'info, UserAccount>>,

    /// The price comes from the owner's own USDC.
    #[account(mut, token::mint = usdc_mint, token::authority = owner)]
    pub owner_usdc: Box<Account<'info, TokenAccount>>,

    #[account(init, payer = owner, space = 8 + CodeAccount::INIT_SPACE, seeds = [CODE_SEED, code.as_bytes()], bump)]
    pub code_account: Box<Account<'info, CodeAccount>>,

    pub token_program: Program<'info, Token>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Buy<'info> {
    pub buyer: Signer<'info>,

    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Box<Account<'info, Config>>,

    #[account(address = config.usdc_mint)]
    pub usdc_mint: Box<Account<'info, Mint>>,
    #[account(mut, address = config.ingot_mint)]
    pub ingot_mint: Box<Account<'info, Mint>>,
    #[account(mut, address = config.vault)]
    pub vault: Box<Account<'info, TokenAccount>>,
    #[account(mut, address = config.forge_fund)]
    pub forge_fund: Box<Account<'info, TokenAccount>>,
    #[account(mut, address = config.house_ingot)]
    pub house_ingot: Box<Account<'info, TokenAccount>>,
    #[account(mut, address = config.custody)]
    pub custody: Box<Account<'info, TokenAccount>>,
    #[account(mut, seeds = [FORGE_STATE_SEED], bump = forge_state.bump)]
    pub forge_state: Box<Account<'info, ForgeState>>,

    /// Only accounts that entered with a code can buy on the curve.
    #[account(mut, seeds = [USER_SEED, buyer.key().as_ref()], bump = buyer_user.bump)]
    pub buyer_user: Box<Account<'info, UserAccount>>,
    /// The account of whoever brought the buyer (checked against the buyer's record); none for the house.
    #[account(mut)]
    pub referrer_user: Option<Box<Account<'info, UserAccount>>>,

    #[account(mut, token::mint = usdc_mint, token::authority = buyer)]
    pub buyer_usdc: Box<Account<'info, TokenAccount>>,
    /// Receives the buyer's liquid INGOT (any INGOT account: one can buy for someone else).
    #[account(mut, token::mint = ingot_mint)]
    pub buyer_ingot: Box<Account<'info, TokenAccount>>,
    /// Receives the interface fee; required only when the fee is above zero.
    #[account(mut, token::mint = usdc_mint)]
    pub interface_usdc: Option<Box<Account<'info, TokenAccount>>>,

    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct PayHouse<'info> {
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Box<Account<'info, Config>>,
    #[account(address = config.usdc_mint)]
    pub usdc_mint: Box<Account<'info, Mint>>,
    #[account(address = config.ingot_mint)]
    pub ingot_mint: Box<Account<'info, Mint>>,
    #[account(mut, address = config.vault)]
    pub vault: Box<Account<'info, TokenAccount>>,
    /// Only the house's account fixed at initialization.
    #[account(mut, address = config.house_usdc)]
    pub house_usdc: Box<Account<'info, TokenAccount>>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct Sell<'info> {
    pub seller: Signer<'info>,

    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Box<Account<'info, Config>>,

    #[account(address = config.usdc_mint)]
    pub usdc_mint: Box<Account<'info, Mint>>,
    #[account(mut, address = config.ingot_mint)]
    pub ingot_mint: Box<Account<'info, Mint>>,
    #[account(mut, address = config.vault)]
    pub vault: Box<Account<'info, TokenAccount>>,
    #[account(mut, address = config.forge_fund)]
    pub forge_fund: Box<Account<'info, TokenAccount>>,

    #[account(mut, token::mint = ingot_mint, token::authority = seller)]
    pub seller_ingot: Box<Account<'info, TokenAccount>>,
    /// Receives the USDC (any USDC account).
    #[account(mut, token::mint = usdc_mint)]
    pub seller_usdc: Box<Account<'info, TokenAccount>>,

    pub token_program: Program<'info, Token>,
}

/// An account acting on its own lots and claims.
#[derive(Accounts)]
pub struct UserOp<'info> {
    pub owner: Signer<'info>,

    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Box<Account<'info, Config>>,

    #[account(mut, seeds = [USER_SEED, owner.key().as_ref()], bump = user.bump)]
    pub user: Box<Account<'info, UserAccount>>,

    #[account(mut, address = config.ingot_mint)]
    pub ingot_mint: Box<Account<'info, Mint>>,
    #[account(mut, address = config.custody)]
    pub custody: Box<Account<'info, TokenAccount>>,
    #[account(mut, address = config.forge_fund)]
    pub forge_fund: Box<Account<'info, TokenAccount>>,
    #[account(mut, seeds = [FORGE_STATE_SEED], bump = forge_state.bump)]
    pub forge_state: Box<Account<'info, ForgeState>>,
    /// The owner's INGOT account: the source of a lock, the destination of claims and exits. It must
    /// belong to the signer: what the program holds for an account (its lots, its Forge share, its
    /// commission) can only be paid into that account's own wallet. Otherwise a fake or hijacked
    /// interface could ask for a claim or an exit paid to someone else, and the wallet would show
    /// almost nothing, since that INGOT leaves the program's custody, not the wallet.
    #[account(mut, token::mint = ingot_mint, token::authority = owner)]
    pub owner_ingot: Box<Account<'info, TokenAccount>>,

    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct SetAutoLock<'info> {
    pub owner: Signer<'info>,
    #[account(mut, seeds = [USER_SEED, owner.key().as_ref()], bump = user.bump)]
    pub user: Box<Account<'info, UserAccount>>,
}

/// Anyone locking an account's Forge rewards into the lot its owner chose.
#[derive(Accounts)]
pub struct Compound<'info> {
    pub caller: Signer<'info>,
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Box<Account<'info, Config>>,
    #[account(mut, seeds = [USER_SEED, user.owner.as_ref()], bump = user.bump)]
    pub user: Box<Account<'info, UserAccount>>,
    #[account(address = config.ingot_mint)]
    pub ingot_mint: Box<Account<'info, Mint>>,
    #[account(mut, address = config.custody)]
    pub custody: Box<Account<'info, TokenAccount>>,
    #[account(mut, address = config.forge_fund)]
    pub forge_fund: Box<Account<'info, TokenAccount>>,
    #[account(mut, seeds = [FORGE_STATE_SEED], bump = forge_state.bump)]
    pub forge_state: Box<Account<'info, ForgeState>>,
    pub token_program: Program<'info, Token>,
}

/// Anyone sharing out the past days of the Forge.
#[derive(Accounts)]
pub struct Distribute<'info> {
    pub caller: Signer<'info>,
    #[account(seeds = [FORGE_SEED], bump)]
    pub forge_fund: Box<Account<'info, TokenAccount>>,
    #[account(mut, seeds = [FORGE_STATE_SEED], bump = forge_state.bump)]
    pub forge_state: Box<Account<'info, ForgeState>>,
}

#[derive(Accounts)]
#[instruction(index: u64)]
pub struct OpenPage<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,
    /// CHECK: created here as the Forge's page `index` (raw layout, see forge.rs).
    #[account(mut, seeds = [forge::PAGE_SEED, &index.to_le_bytes()], bump)]
    pub page: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}

/// Anyone applying time to any account (unlocking, expired buckets to the Forge).
#[derive(Accounts)]
pub struct Expire<'info> {
    pub caller: Signer<'info>,

    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Box<Account<'info, Config>>,

    #[account(mut, seeds = [USER_SEED, user.owner.as_ref()], bump = user.bump)]
    pub user: Box<Account<'info, UserAccount>>,

    #[account(address = config.ingot_mint)]
    pub ingot_mint: Box<Account<'info, Mint>>,
    #[account(mut, address = config.custody)]
    pub custody: Box<Account<'info, TokenAccount>>,
    #[account(mut, address = config.forge_fund)]
    pub forge_fund: Box<Account<'info, TokenAccount>>,

    pub token_program: Program<'info, Token>,
}

// ------------------------------------------------------------------------------------ events

#[event]
pub struct Initialized {
    pub usdc_mint: Pubkey,
    pub ingot_mint: Pubkey,
    pub vault: Pubkey,
    pub forge_fund: Pubkey,
    pub house: Pubkey,
    pub starter: Pubkey,
    pub start_code: String,
}

#[event]
pub struct SignedUp {
    pub owner: Pubkey,
    pub referrer: Pubkey,
    pub code: String,
}

#[event]
pub struct NameSet {
    pub owner: Pubkey,
    pub code: String,
}

/// A code without an ending was taken: `usdc` went into the vault, `to_forge` INGOT was minted to the Forge.
#[event]
pub struct PlainNameBought {
    pub owner: Pubkey,
    pub code: String,
    pub usdc: u64,
    pub to_forge: u64,
    pub reserve_after: u64,
}

#[event]
pub struct Bought {
    pub buyer: Pubkey,
    pub usdc_in: u64,
    pub interface_fee: u64,
    /// The interface's USDC account that received the fee (a creator's link, a bot, a wallet).
    pub interface: Option<Pubkey>,
    pub usdc_to_vault: u64,
    pub emitted: u64,
    pub to_buyer: u64,
    pub lock_term: u8,
    pub to_forge: u64,
    pub to_house: u64,
    pub burned: u64,
    pub referrer: Option<Pubkey>,
    pub commission_paid: u64,
    pub commission_pending: u64,
    pub released: u64,
    pub reserve_after: u64,
}

#[event]
pub struct Sold {
    pub seller: Pubkey,
    pub ingot_in: u64,
    pub burned: u64,
    pub to_forge: u64,
    pub walked_down: u64,
    pub usdc_gross: u64,
    pub to_house: u64,
    pub to_seller: u64,
    pub reserve_after: u64,
}

#[event]
pub struct Locked {
    pub owner: Pubkey,
    pub term: u8,
    pub amount: u64,
    pub released: u64,
    pub lot_after: u64,
}

#[event]
pub struct UnlockedClaimed {
    pub owner: Pubkey,
    pub amount: u64,
    pub lock_into: u8,
    pub released: u64,
}

#[event]
pub struct ExitedEarly {
    pub owner: Pubkey,
    pub term: u8,
    pub amount: u64,
    pub to_wallet: u64,
    pub burned: u64,
    pub to_forge: u64,
}

#[event]
pub struct AutoRenewSet {
    pub owner: Pubkey,
    pub term: u8,
    pub on: bool,
}

#[event]
pub struct CommissionClaimed {
    pub owner: Pubkey,
    pub amount: u64,
}

#[event]
pub struct ForgeDistributed {
    /// The payout day k (its noon: 12:00 UTC + k days since 1970-01-01).
    pub period: i64,
    pub amount: u64,
    /// The total weight at that noon, in micro-INGOT × weight in basis points (100% = 10,000): an
    /// account's share of the day is its weight divided by this.
    pub total_weight: u128,
}

#[event]
pub struct ForgeClaimed {
    pub owner: Pubkey,
    pub amount: u64,
    pub lock_into: u8,
    pub released: u64,
}

#[event]
pub struct AutoLockSet {
    pub owner: Pubkey,
    pub term: u8,
}

/// The house's USDC moved out of the vault to the house's account.
#[event]
pub struct HousePaid {
    pub amount: u64,
}

#[event]
pub struct BucketsExpired {
    pub owner: Pubkey,
    pub amount: u64,
}

// ------------------------------------------------------------------------------------ errors

#[error_code]
pub enum CurveError {
    #[msg("The amount must be above zero")]
    ZeroAmount,
    #[msg("The interface fee is above 2%")]
    InterfaceFeeTooHigh,
    #[msg("An interface fee needs the interface's USDC account")]
    MissingInterfaceAccount,
    #[msg("The interface account cannot be the vault")]
    InvalidInterfaceAccount,
    #[msg("The amount is too small to give the buyer any INGOT")]
    DustAmount,
    #[msg("The result is below the minimum you set")]
    SlippageExceeded,
    #[msg("Arithmetic overflow")]
    MathOverflow,
    #[msg("Invariant failed: the vault holds less than the reserve")]
    VaultBelowReserve,
    #[msg("Invariant failed: the reserve is below what the curve owes")]
    ReserveBelowOwed,
    #[msg("Invariant failed: the custody account holds less than the accounts are owed")]
    CustodyMismatch,
    #[msg("The USDC mint must have 6 decimals")]
    WrongDecimals,
    #[msg("Only the program's upgrade authority can initialize the curve")]
    NotUpgradeAuthority,
    #[msg("The code does not match the address")]
    WrongCode,
    #[msg("A code with a name is NAME-SUFFIX: a name of 3 to 12, a suffix of 3 or 4, capital letters or digits, at most 16 in all")]
    InvalidName,
    #[msg("The term must be 3, 6 or 12 months")]
    InvalidTerm,
    #[msg("This is not the account that brought the buyer")]
    WrongReferrer,
    #[msg("Not that much is locked")]
    NotEnoughLocked,
    #[msg("Time cannot go backwards")]
    TimeBackwards,
    #[msg("Too many pending buckets")]
    TooManyBuckets,
    #[msg("Too many days of the Forge are not shared out yet: call distribute first")]
    TooManyPending,
    #[msg("A page of the Forge this instruction needs was not passed (or is not open)")]
    PageMissing,
    #[msg("Invariant failed: the Forge holds less than it owes")]
    ForgeBelowOwed,
    #[msg("Auto-lock of Forge rewards is off for this account")]
    AutoLockOff,
    #[msg("The token's name (1 to 32), symbol (1 to 10) or link (at most 200) is out of bounds")]
    InvalidMetadata,
    #[msg("This page of the Forge is already open")]
    PageAlreadyOpen,
    #[msg("The mainnet build takes only the official USDC mint and the house program's house and USDC account")]
    NotPinned,
    #[msg("A code without an ending is a name of 3 to 12, capital letters or digits")]
    InvalidPlainName,
}
