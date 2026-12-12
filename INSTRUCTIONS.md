# Athanor programs: what each instruction can and cannot do

Two programs, both frozen at launch (the upgrade authority is burned after initialization, so no one
can change them): `athanor`, the INGOT curve with its vault, lots, codes and the Forge, and
`athanor_house`, which receives the house fees and shares them among deposited ATHR.

## Guarantees that hold for every instruction

- USDC leaves the vault only in two ways: a sale on the curve, priced by the curve and paid to the
  seller's chosen account, and `pay_house`, which moves exactly the house's 1% of past sales to the
  house's USDC account fixed at initialization.
- No instruction moves the vault, the Forge or anyone's locked INGOT to an address chosen by someone
  else. There is no administrator, no pause, no parameter that can be changed.
- What the program holds for an account (what unlocked in its lots, an early exit, its Forge share,
  its commission) and what a house position is owed are paid only into token accounts owned by the
  wallet that signs. No transaction, whoever builds it, can have them paid to another wallet.
- After every instruction that moves value, the program checks its books and fails the whole
  transaction if one does not hold: the vault holds at least the reserve plus what is owed to the
  house; the reserve never falls below what the curve owes for every INGOT ever issued; the custody
  account holds at least what the accounts are owed; the Forge holds at least what it has shared out
  and not yet paid.
- Every rounding favours the vault (and, on lots, whoever stays locked).
- Tokens sent directly to any of the program's accounts (the vault, the Forge, custody) change no one's
  balance and stop nothing. INGOT sent to the Forge is shared out at the next noon.
- Only classic SPL Token accounts and mints are accepted. INGOT has no freeze authority; its only mint
  authority is the program.

## `athanor`

| Instruction | Who can call it | What it does | What it can never do |
|---|---|---|---|
| `initialize` | Only the program's upgrade authority, once | Creates the INGOT mint, the USDC vault, the Forge, custody and the house INGOT account; fixes the USDC mint, the house and its USDC account, and the starter's wallet and code; writes INGOT's immutable name, symbol and image link | Run a second time; be called by anyone else |
| `signup` | Any wallet, for itself, once | Opens the account with an existing code; the referrer is fixed for ever; creates the account's automatic code | Choose a referrer without an existing code; change the referrer later; open an account for someone else |
| `set_name` | The account's owner | Adds a named code NAME-SUFFIX (first come, first served); earlier codes keep working | Take a code that exists; take a code for another wallet |
| `set_plain_name` | The account's owner | Adds a code without an ending (the name alone, 3–12 capital letters or digits), first come, first served, for 20 USDC from the owner's own USDC account: the USDC goes into the vault as a purchase on the curve and all the INGOT it mints goes to the Forge; earlier codes keep working | Take a code that exists; take a code for another wallet; pay with someone else's USDC; mint to any account but the Forge; be sold, moved or closed later |
| `buy` | Any account holder | Takes the buyer's USDC (minus an optional interface fee of at most 2%, paid to the account the transaction names) into the vault and mints INGOT along the curve: 88% to the buyer (liquid, or locked for 3, 6 or 12 months), 8% to the Forge, 2% to the code that brought the buyer (to claim within its cap, else pending for 72 hours after the day ends), 1% to the house; 1% is never minted (burned) | Charge an interface fee above 2%; send the fee to the vault; pay a referrer other than the one fixed at signup; mint less than the buyer's minimum; take USDC for a purchase that gives the buyer nothing |
| `sell` | Anyone holding INGOT | Burns 1%, sends 3% to the Forge, sells the rest down the curve and pays the seller from the vault; 1% of the payout stays in the vault for the house | Pay more than the curve's price; pay less than the seller's minimum; depend on the house's USDC account |
| `pay_house` | Anyone | Moves exactly the house's owed USDC from the vault to the house's USDC account fixed at initialization | Move any other amount; send it anywhere else |
| `lock` | The account's owner | Moves the owner's liquid INGOT into the 3, 6 or 12-month lot (weighted-average term); raises the cap; releases pending code commissions as liquid commission to claim | Lock someone else's INGOT |
| `claim_unlocked` | The account's owner | Takes everything that has unlocked, to the owner's own INGOT account or into a lot | Take anything still locked; pay into another wallet's account |
| `exit_early` | The account's owner | Takes an amount out of a lot early: 80% to the owner's own INGOT account, 10% burned, 10% to the Forge; asking for more than is locked takes what is locked | Touch another account's lot; pay into another wallet's account |
| `set_auto_renew` | The account's owner | Keeps a lot at its full term (nothing unlocks) or lets it unlock linearly again | Change another account's lot |
| `claim_commission` | The account's owner | Takes the code commission received within the cap, to the owner's own INGOT account | Take commission above the cap (it waits 72 hours for a lock, then goes to the Forge); pay into another wallet's account |
| `claim_forge` | The account's owner | Takes what the account received from the Forge, to the owner's own INGOT account or into a lot | Take another account's share; take more than the share counted for each day; pay into another wallet's account |
| `set_auto_lock` | The account's owner | Chooses whether Forge rewards go into a lot automatically, and which | Change another account's choice |
| `compound` | Anyone | For an account whose owner turned auto-lock on, locks its Forge rewards into the lot the owner chose | Move anything out of the account; act on an account with auto-lock off |
| `distribute` | Anyone | Shares out the past days of the Forge (everything not yet owed, at each noon, by weighted locked INGOT) | Pay anyone directly; share out a day before its noon |
| `open_page` | Anyone, paying the rent | Opens a page of the Forge's daily records (64 days) | Close or rewrite a page; be blocked by lamports sent to the page's address beforehand |
| `expire` | Anyone | Applies time to an account: unlocking, and pending commissions past their 72 hours going to the Forge | Move anything to anyone but the account's owner's records and the Forge |

## `athanor_house`

| Instruction | Who can call it | What it does | What it can never do |
|---|---|---|---|
| `initialize` | Only the program's upgrade authority, once | Mints exactly 1,000 ATHR to the recipient, gives up the mint authority for ever, writes ATHR's immutable metadata, creates the house's USDC account and the ATHR escrow | Mint ATHR again (no one can) |
| `deposit` | Any ATHR holder | Deposits ATHR; from then on the position receives its share of the house fees that arrive. Refused while the curve still holds the house's USDC from sales: `pay_house` goes first (anyone can call it in the same transaction). If the house's USDC account cannot be used, the deposit does not wait for `pay_house` | Receive fees that arrived before the deposit |
| `claim` | The position's owner | Takes the position's share of the house fees (INGOT and USDC), to the owner's own accounts. If a USDC account involved cannot be used, the USDC part stays owed to the position | Take more than the position's exact share; pay into the house's own fee accounts or another wallet's accounts |
| `withdraw` | The position's owner | Pays what is owed first, to the owner's own accounts (the USDC part waits if a USDC account involved cannot be used), then returns the deposited ATHR | Withdraw someone else's ATHR; pay into another wallet's accounts |

ATHR gives no power over either program: there is no vote and nothing to change.
