//! The token's name, symbol and image on chain, the way wallets, explorers and aggregators read them
//! (Metaplex Token Metadata). Created once, at `initialize`, while the program can still sign for the
//! mint, and immutable: nobody can change the name, the symbol or the link afterwards.
//!
//! The instruction (`CreateMetadataAccountV3`) is built by hand, so the program needs no extra crate.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use anchor_lang::solana_program::program::invoke_signed;

pub const TOKEN_METADATA_PROGRAM: Pubkey = pubkey!("metaqbxxUerdq28cj1RbAWkYQm3ybzjb6a8bt518x1s");
pub const MAX_NAME: usize = 32;
pub const MAX_SYMBOL: usize = 10;
pub const MAX_URI: usize = 200;
/// `CreateMetadataAccountV3` in the Token Metadata program.
const CREATE_V3: u8 = 33;

/// The metadata account of a mint: PDA ["metadata", Token Metadata program, mint].
pub fn metadata_pda(mint: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[b"metadata", TOKEN_METADATA_PROGRAM.as_ref(), mint.as_ref()], &TOKEN_METADATA_PROGRAM).0
}

pub fn valid(name: &str, symbol: &str, uri: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_NAME && !symbol.is_empty() && symbol.len() <= MAX_SYMBOL && uri.len() <= MAX_URI
}

/// The instruction data: name, symbol, uri, no royalties, no creators, no collection, no uses,
/// not mutable, no collection details.
pub fn create_v3_data(name: &str, symbol: &str, uri: &str) -> Vec<u8> {
    let mut d = Vec::with_capacity(1 + 12 + name.len() + symbol.len() + uri.len() + 7);
    d.push(CREATE_V3);
    for s in [name, symbol, uri] {
        d.extend_from_slice(&(s.len() as u32).to_le_bytes());
        d.extend_from_slice(s.as_bytes());
    }
    d.extend_from_slice(&0u16.to_le_bytes()); // seller_fee_basis_points
    d.push(0); // creators: None
    d.push(0); // collection: None
    d.push(0); // uses: None
    d.push(0); // is_mutable: false
    d.push(0); // collection_details: None
    d
}

/// Creates the immutable metadata of `mint`. `authority` is the mint's authority (a PDA of this
/// program, signing with `signer`) and becomes the metadata's update authority, which nothing uses
/// since the metadata cannot change.
#[allow(clippy::too_many_arguments)]
pub fn create<'info>(
    metadata: &AccountInfo<'info>,
    mint: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    payer: &AccountInfo<'info>,
    system_program: &AccountInfo<'info>,
    rent: &AccountInfo<'info>,
    token_metadata_program: &AccountInfo<'info>,
    name: &str,
    symbol: &str,
    uri: &str,
    signer: &[&[&[u8]]],
) -> Result<()> {
    let ix = Instruction {
        program_id: TOKEN_METADATA_PROGRAM,
        accounts: vec![
            AccountMeta::new(metadata.key(), false),
            AccountMeta::new_readonly(mint.key(), false),
            AccountMeta::new_readonly(authority.key(), true),
            AccountMeta::new(payer.key(), true),
            AccountMeta::new_readonly(authority.key(), true),
            AccountMeta::new_readonly(system_program.key(), false),
            AccountMeta::new_readonly(rent.key(), false),
        ],
        data: create_v3_data(name, symbol, uri),
    };
    invoke_signed(
        &ix,
        &[
            metadata.clone(),
            mint.clone(),
            authority.clone(),
            payer.clone(),
            authority.clone(),
            system_program.clone(),
            rent.clone(),
            token_metadata_program.clone(),
        ],
        signer,
    )?;
    Ok(())
}
