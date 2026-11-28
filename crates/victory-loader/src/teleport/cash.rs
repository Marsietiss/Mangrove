//! The story wallet is the currency_cash inventory item. Grant it through
//! the same inventory transaction as a pickup so the title owns the update.

use victory_core::teleport::cash::{Command, Reply, grant_that_fits};

// Inventory ABI and build identifiers cross-checked against VIper
// (GPL-3.0-or-later), viper-layout and viper-rt at 4d25e17d. Wallet behavior
// was live-tested by the author of https://github.com/viper-community/viper/pull/1.
const INVENTORY_GET: usize = 0x050a_b0d0;
const ITEM_COUNT: usize = 0x00d1_5860;
const ADD_ITEMS: usize = 0x011f_c930;
const NO_TRANSACTION: usize = 0x0ab3_cd80;
const ENTITY_ID: usize = 0x9c;
const QUERY: usize = 0x190;
const CASH: u32 = 0x7c40_7083;
const PICKUP_REASON: u32 = 0xbc94_03c8;

const CHECKS: [(usize, &[u8]); 3] = [
    (INVENTORY_GET, &[0x48, 0x83, 0xec, 0x28, 0xe8, 0x17, 0, 0, 0, 0x48, 0x85, 0xc0, 0x74, 0x09, 0x48, 0x8b]),
    (ITEM_COUNT, &[0x56, 0x57, 0x48, 0x81, 0xec, 0xf8, 0, 0, 0, 0x89, 0xd6, 0x8b, 0x51, 0x30, 0x48, 0x89, 0xcf, 0x85, 0xd2, 0x0f, 0x84, 0x95, 0, 0, 0]),
    (ADD_ITEMS, &[0x4d, 0x85, 0xc9, 0x0f, 0x8f, 0xa7, 0x7e, 0xcc, 0x01, 0x8b, 0x05, 0x41, 0x04, 0x94, 0x09, 0x89, 0x02, 0xc3]),
];

/// The caller supplies the mapped, still-stopped title image.
pub(super) unsafe fn verify(base: usize, size: usize) -> bool {
    NO_TRANSACTION + size_of::<u32>() <= size
        && CHECKS.iter().all(|&(rva, expected)| {
            rva + expected.len() <= size && {
                // SAFETY: image is mapped and the range is inside it.
                unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) == expected }
            }
        })
}

/// The caller is on the game thread with a verified title image and live ped.
pub(super) unsafe fn execute(base: usize, ped: *mut u8, command: Command) -> Result<Reply, String> {
    // SAFETY: the caller validated the live CPed and all called sites.
    unsafe {
        let inventory = player_inventory(base, ped)?;
        let previous = item_count(base, inventory, CASH);
        let Command::Grant(requested) = command else {
            return Ok(Reply::Balance(previous));
        };
        let amount = grant_that_fits(previous, requested);
        if amount == 0 {
            return Ok(Reply::Full(previous));
        }
        let transaction = match grant_item(base, inventory, CASH, amount) {
            Ok(transaction) => transaction,
            Err(error) => {
                tracing::info!(requested, amount, previous, %error, "mod menu: wallet transaction failed");
                return Err(error);
            }
        };
        tracing::info!(requested, amount, previous, transaction, "mod menu: wallet transaction submitted");
        Ok(Reply::Submitted { previous, amount, transaction })
    }
}

pub(super) unsafe fn player_inventory(base: usize, ped: *mut u8) -> Result<usize, String> {
    // SAFETY: caller supplies a live ped and verified inventory code.
    unsafe {
        let entity = ped.add(ENTITY_ID).cast::<u32>().read();
        let inventory_for: unsafe extern "C" fn(u32) -> usize =
            std::mem::transmute(base + INVENTORY_GET);
        let inventory = inventory_for(entity);
        if !(0x10000..(1usize << 47) - 0x1000).contains(&inventory) {
            return Err("The local player has no live inventory.".into());
        }
        Ok(inventory)
    }
}

pub(super) unsafe fn item_count(base: usize, inventory: usize, hash: u32) -> u32 {
    // SAFETY: caller supplies the verified inventory code and live inventory.
    unsafe {
        let count: unsafe extern "C" fn(usize, u32) -> i32 = std::mem::transmute(base + ITEM_COUNT);
        count(inventory + QUERY, hash).max(0) as u32
    }
}

pub(super) unsafe fn grant_item(base: usize, inventory: usize, item: u32, amount: u32) -> Result<u32, String> {
    // SAFETY: caller supplies a live inventory and verified inventory code.
    unsafe {
        let query = ((inventory + QUERY + 8) as *const usize).read();
        if !(0x10000..1usize << 47).contains(&query) {
            return Err("The player's inventory is still initializing.".into());
        }
        let none = ((base + NO_TRANSACTION) as *const u32).read_volatile();
        let mut transaction = none;
        let add: unsafe extern "C" fn(usize, *mut u32, u32, i64, u32, *const u8) =
            std::mem::transmute(base + ADD_ITEMS);
        add(query, &mut transaction, item, i64::from(amount), PICKUP_REASON, &0);
        if transaction == none {
            return Err("The game refused the inventory transaction.".into());
        }
        Ok(transaction)
    }
}
