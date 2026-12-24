use std::collections::HashMap;

use eyre::ensure;
use solana_sdk::{account::Account, pubkey::Pubkey};

use crate::{HolderShares, MintInfo};

// A token account starts with its mint, its owner, then its balance, on both token programs.
const OWNER: std::ops::Range<usize> = 32..64;
const AMOUNT: std::ops::Range<usize> = 64..72;

/// Shares of supply held by the largest wallets among `accounts`, a mint's largest token
/// accounts. One wallet can hold several accounts, so they are added up by owner.
///
/// Accounts owned by a program address are left out. Those are mostly pool vaults and lockers,
/// and counting them would fail nearly every token that trades. The cost is that supply parked
/// in a program is not seen here.
pub fn holder_shares(mint: &MintInfo, accounts: &[Account]) -> eyre::Result<HolderShares> {
    ensure!(mint.supply > 0, "Mint {} has no supply", mint.mint);

    let mut by_owner: HashMap<Pubkey, u64> = HashMap::new();
    for account in accounts {
        ensure!(
            account.owner == mint.token_program && account.data.len() >= AMOUNT.end,
            "A holder of {} is not a token account",
            mint.mint
        );
        let owner = Pubkey::try_from(&account.data[OWNER])?;
        if !owner.is_on_curve() {
            continue;
        }
        let amount = u64::from_le_bytes(account.data[AMOUNT].try_into()?);
        let held = by_owner.entry(owner).or_default();
        *held = held.saturating_add(amount);
    }

    let mut held: Vec<u64> = by_owner.into_values().collect();
    held.sort_unstable_by(|a, b| b.cmp(a));
    let share = |n: usize| {
        let sum: u128 = held.iter().take(n).map(|v| u128::from(*v)).sum();
        sum as f64 / mint.supply as f64
    };
    Ok(HolderShares {
        top1: share(1),
        top10: share(10),
    })
}

#[cfg(test)]
mod tests {
    use solana_sdk::pubkey;

    use super::*;

    const TOKEN_PROGRAM: Pubkey = pubkey!("TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA");
    // Real wallet-style keys: `Pubkey::new_unique` does not promise a point on the curve.
    const WALLETS: [Pubkey; 2] = [
        pubkey!("So11111111111111111111111111111111111111112"),
        pubkey!("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v"),
    ];

    fn mint(supply: u64) -> MintInfo {
        MintInfo {
            mint: Pubkey::new_unique(),
            token_program: TOKEN_PROGRAM,
            decimals: 6,
            supply,
            mint_authority: None,
            freeze_authority: None,
            permanent_delegate: false,
            transfer_hook: false,
            transfer_fee_bps: 0,
        }
    }

    fn holding(owner: Pubkey, amount: u64) -> Account {
        let mut data = vec![0u8; 165];
        data[OWNER].copy_from_slice(owner.as_ref());
        data[AMOUNT].copy_from_slice(&amount.to_le_bytes());
        Account {
            owner: TOKEN_PROGRAM,
            data,
            ..Default::default()
        }
    }

    fn program_address() -> Pubkey {
        Pubkey::find_program_address(&[b"vault"], &TOKEN_PROGRAM).0
    }

    #[test]
    fn test_accounts_of_one_wallet_are_added_up() {
        assert!(WALLETS.iter().all(Pubkey::is_on_curve));
        let accounts = [
            holding(WALLETS[0], 100),
            holding(WALLETS[1], 150),
            holding(WALLETS[0], 100),
        ];
        let shares = holder_shares(&mint(1_000), &accounts).unwrap();
        assert_eq!((shares.top1, shares.top10), (0.2, 0.35));
    }

    #[test]
    fn test_program_owned_supply_is_not_a_wallet() {
        let accounts = [holding(program_address(), 900), holding(WALLETS[0], 50)];
        let shares = holder_shares(&mint(1_000), &accounts).unwrap();
        assert_eq!((shares.top1, shares.top10), (0.05, 0.05));
    }

    #[test]
    fn test_no_supply_is_an_error_not_a_clean_result() {
        assert!(holder_shares(&mint(0), &[]).is_err());
    }

    #[test]
    fn test_unexpected_account_is_an_error() {
        let mut other = holding(WALLETS[0], 1);
        other.owner = Pubkey::new_unique();
        assert!(holder_shares(&mint(10), &[other]).is_err());
    }
}
