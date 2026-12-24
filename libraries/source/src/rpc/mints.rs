use eyre::ensure;
use solana_sdk::{account::Account, pubkey, pubkey::Pubkey};

use crate::MintInfo;

const TOKEN_PROGRAM: Pubkey = pubkey!("TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA");
const TOKEN_2022_PROGRAM: Pubkey = pubkey!("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");

const MINT_LEN: usize = 82;
// Token-2022 pads a mint to the token-account length, then one account-type byte, then the
// extension entries: u16 type, u16 length, value.
const EXTENSIONS_START: usize = 166;

const EXT_TRANSFER_FEE_CONFIG: u16 = 1;
const EXT_PERMANENT_DELEGATE: u16 = 12;
const EXT_TRANSFER_HOOK: u16 = 14;

pub fn decode_mint(mint: Pubkey, account: &Account) -> eyre::Result<MintInfo> {
    ensure!(
        account.owner == TOKEN_PROGRAM || account.owner == TOKEN_2022_PROGRAM,
        "Mint {mint} is owned by {}, not a token program",
        account.owner
    );
    let data = &account.data;
    ensure!(
        data.len() >= MINT_LEN,
        "Mint {mint} is {} bytes long",
        data.len()
    );

    let mut info = MintInfo {
        mint,
        token_program: account.owner,
        decimals: data[44],
        supply: u64::from_le_bytes(data[36..44].try_into()?),
        mint_authority: optional_key(&data[0..36])?,
        freeze_authority: optional_key(&data[46..82])?,
        permanent_delegate: false,
        transfer_hook: false,
        transfer_fee_bps: 0,
    };
    if account.owner == TOKEN_2022_PROGRAM && data.len() > EXTENSIONS_START {
        read_extensions(&data[EXTENSIONS_START..], &mut info)?;
    }
    Ok(info)
}

// A 4-byte tag (0 or 1) followed by the key.
fn optional_key(bytes: &[u8]) -> eyre::Result<Option<Pubkey>> {
    Ok(match u32::from_le_bytes(bytes[..4].try_into()?) {
        0 => None,
        _ => Some(Pubkey::try_from(&bytes[4..36])?),
    })
}

fn read_extensions(mut rest: &[u8], info: &mut MintInfo) -> eyre::Result<()> {
    while rest.len() >= 4 {
        let kind = u16::from_le_bytes([rest[0], rest[1]]);
        let len = u16::from_le_bytes([rest[2], rest[3]]) as usize;
        if kind == 0 {
            break;
        }
        ensure!(
            rest.len() >= 4 + len,
            "Mint {} has a truncated extension {kind}",
            info.mint
        );
        let value = &rest[4..4 + len];
        match kind {
            // Two fee schedules: the outgoing one and the one replacing it. Either can be the
            // one in force, so report the higher.
            EXT_TRANSFER_FEE_CONFIG => {
                ensure!(len >= 108, "Mint {} has a short fee config", info.mint);
                let older = u16::from_le_bytes([value[88], value[89]]);
                let newer = u16::from_le_bytes([value[106], value[107]]);
                info.transfer_fee_bps = older.max(newer);
            }
            EXT_PERMANENT_DELEGATE => {
                info.permanent_delegate = value.iter().any(|b| *b != 0);
            }
            EXT_TRANSFER_HOOK => {
                ensure!(len >= 64, "Mint {} has a short transfer hook", info.mint);
                info.transfer_hook = value[32..64].iter().any(|b| *b != 0);
            }
            _ => {}
        }
        rest = &rest[4 + len..];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mint_data(authority: Option<Pubkey>, freeze: Option<Pubkey>) -> Vec<u8> {
        let mut data = vec![0u8; MINT_LEN];
        if let Some(key) = authority {
            data[0] = 1;
            data[4..36].copy_from_slice(key.as_ref());
        }
        data[36..44].copy_from_slice(&1_000u64.to_le_bytes());
        data[44] = 6;
        data[45] = 1;
        if let Some(key) = freeze {
            data[46] = 1;
            data[50..82].copy_from_slice(key.as_ref());
        }
        data
    }

    fn account(owner: Pubkey, data: Vec<u8>) -> Account {
        Account {
            owner,
            data,
            ..Default::default()
        }
    }

    fn with_extension(kind: u16, value: &[u8]) -> Vec<u8> {
        let mut data = mint_data(None, None);
        data.resize(EXTENSIONS_START, 0);
        data.extend_from_slice(&kind.to_le_bytes());
        data.extend_from_slice(&(value.len() as u16).to_le_bytes());
        data.extend_from_slice(value);
        data
    }

    fn decode_2022(data: Vec<u8>) -> eyre::Result<MintInfo> {
        decode_mint(Pubkey::new_unique(), &account(TOKEN_2022_PROGRAM, data))
    }

    #[test]
    fn test_decodes_authorities_supply_and_decimals() {
        let (authority, freeze) = (Pubkey::new_unique(), Pubkey::new_unique());
        let mint = Pubkey::new_unique();
        let data = mint_data(Some(authority), Some(freeze));
        let info = decode_mint(mint, &account(TOKEN_PROGRAM, data)).unwrap();
        assert_eq!(info.mint_authority, Some(authority));
        assert_eq!(info.freeze_authority, Some(freeze));
        assert_eq!((info.supply, info.decimals), (1_000, 6));

        let clean = decode_mint(mint, &account(TOKEN_PROGRAM, mint_data(None, None))).unwrap();
        assert_eq!(clean.mint_authority, None);
        assert_eq!(clean.freeze_authority, None);
    }

    #[test]
    fn test_rejects_accounts_that_are_not_mints() {
        let mint = Pubkey::new_unique();
        let stranger = account(Pubkey::new_unique(), mint_data(None, None));
        assert!(decode_mint(mint, &stranger).is_err());
        assert!(decode_mint(mint, &account(TOKEN_PROGRAM, vec![0; 10])).is_err());
    }

    #[test]
    fn test_reads_token_2022_extensions() {
        let mut fee = vec![0u8; 108];
        fee[88..90].copy_from_slice(&50u16.to_le_bytes());
        fee[106..108].copy_from_slice(&300u16.to_le_bytes());
        let info = decode_2022(with_extension(EXT_TRANSFER_FEE_CONFIG, &fee)).unwrap();
        assert_eq!(info.transfer_fee_bps, 300);

        let info = decode_2022(with_extension(EXT_PERMANENT_DELEGATE, &[7; 32])).unwrap();
        assert!(info.permanent_delegate && !info.transfer_hook);

        // The hook authority alone does not make a hook: only a program id does.
        let mut hook = vec![0u8; 64];
        hook[..32].fill(9);
        let info = decode_2022(with_extension(EXT_TRANSFER_HOOK, &hook)).unwrap();
        assert!(!info.transfer_hook);
        hook[32..].fill(9);
        let info = decode_2022(with_extension(EXT_TRANSFER_HOOK, &hook)).unwrap();
        assert!(info.transfer_hook);
    }

    #[test]
    fn test_truncated_extension_is_an_error_not_a_clean_mint() {
        let mut data = with_extension(EXT_PERMANENT_DELEGATE, &[7; 32]);
        data.truncate(data.len() - 1);
        assert!(decode_2022(data).is_err());
    }
}
