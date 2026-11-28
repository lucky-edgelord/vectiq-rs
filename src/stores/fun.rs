//! Levels, the economy and giveaways (Python `stores/levels.py`, `stores/economy.py`, `GiveawayStore`).
//! Anything that moves XP or coins runs in one transaction on the connection, so nothing can interleave.

use rand::seq::SliceRandom;
use rand::Rng;
use rusqlite::{params, OptionalExtension};

use crate::db::{i, opt_i, s, Db, Row};
use crate::p;
use crate::util::now;

const DAY: i64 = 86400;

/// Total XP needed to *reach* `level` (MEE6's curve: 5n² + 50n + 100 per step).
pub fn xp_for_level(level: i64) -> i64 {
    (0..level).map(|n| 5 * n * n + 50 * n + 100).sum()
}

pub fn level_for_xp(xp: i64) -> i64 {
    let mut level = 0;
    while xp >= xp_for_level(level + 1) {
        level += 1;
    }
    level
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rank {
    pub user_id: String,
    pub xp: i64,
    pub level: i64,
    pub messages: i64,
    pub position: i64,
}

impl Rank {
    pub fn into_level(&self) -> i64 {
        self.xp - xp_for_level(self.level)
    }
    pub fn level_span(&self) -> i64 {
        xp_for_level(self.level + 1) - xp_for_level(self.level)
    }
}

#[derive(Clone)]
pub struct Levels {
    pub(crate) db: Db,
}

impl Levels {
    /// Give message XP unless on cooldown. `Some((rank, leveled_up))`, or None on cooldown.
    pub async fn award(
        &self,
        gid: &str,
        uid: &str,
        xp_min: i64,
        xp_max: i64,
        cooldown: f64,
    ) -> anyhow::Result<Option<(Rank, bool)>> {
        let amount = rand::thread_rng().gen_range(xp_min.min(xp_max)..=xp_max.max(xp_min));
        let (g, u) = (gid.to_string(), uid.to_string());
        let t =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        self.db
            .with_conn(move |c| {
                let tx = c.transaction()?;
                let row: Option<(i64, i64, i64, f64)> = tx
                    .query_row(
                        "SELECT xp, level, messages, last_xp_at FROM levels WHERE guild_id=? AND user_id=?",
                        [&g, &u],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, Option<f64>>(3)?.unwrap_or(0.0))),
                    )
                    .optional()?;
                let (xp, level, messages, last) = match row {
                    Some(r) => r,
                    None => {
                        tx.execute("INSERT INTO levels (guild_id,user_id) VALUES (?,?)", [&g, &u])?;
                        (0, 0, 0, 0.0)
                    }
                };
                if t - last < cooldown {
                    tx.execute("UPDATE levels SET messages=messages+1 WHERE guild_id=? AND user_id=?", [&g, &u])?;
                    tx.commit()?;
                    return Ok(None);
                }
                let xp = xp + amount;
                let new = level_for_xp(xp);
                tx.execute(
                    "UPDATE levels SET xp=?, level=?, messages=messages+1, last_xp_at=? WHERE guild_id=? AND user_id=?",
                    params![xp, new, t, g, u],
                )?;
                tx.commit()?;
                Ok(Some((Rank { user_id: u, xp, level: new, messages: messages + 1, position: 0 }, new > level)))
            })
            .await
    }

    /// Admin grant or removal (never below zero).
    pub async fn add_xp(&self, gid: &str, uid: &str, amount: i64) -> anyhow::Result<Rank> {
        let (g, u) = (gid.to_string(), uid.to_string());
        self.db
            .with_conn(move |c| {
                let tx = c.transaction()?;
                tx.execute("INSERT OR IGNORE INTO levels (guild_id,user_id) VALUES (?,?)", [&g, &u])?;
                let have: i64 =
                    tx.query_row("SELECT xp FROM levels WHERE guild_id=? AND user_id=?", [&g, &u], |r| r.get(0))?;
                let xp = (have + amount).max(0);
                tx.execute(
                    "UPDATE levels SET xp=?, level=? WHERE guild_id=? AND user_id=?",
                    params![xp, level_for_xp(xp), g, u],
                )?;
                tx.commit()
            })
            .await?;
        self.rank(gid, uid).await
    }

    pub async fn rank(&self, gid: &str, uid: &str) -> anyhow::Result<Rank> {
        let r =
            self.db.one("SELECT xp, level, messages FROM levels WHERE guild_id=? AND user_id=?", p![gid, uid]).await?;
        let (xp, level, messages) = r.map_or((0, 0, 0), |r| (i(&r, "xp"), i(&r, "level"), i(&r, "messages")));
        let ahead = self
            .db
            .scalar("SELECT COUNT(*) FROM levels WHERE guild_id=? AND xp>?", p![gid, xp], 0.into())
            .await?
            .as_i64()
            .unwrap_or(0);
        Ok(Rank { user_id: uid.into(), xp, level, messages, position: ahead + 1 })
    }

    pub async fn leaderboard(&self, gid: &str, limit: i64, offset: i64) -> anyhow::Result<Vec<Rank>> {
        let rows = self
            .db
            .all(
                "SELECT user_id, xp, level, messages FROM levels WHERE guild_id=? ORDER BY xp DESC, user_id LIMIT ? OFFSET ?",
                p![gid, limit, offset],
            )
            .await?;
        Ok(rows
            .iter()
            .enumerate()
            .map(|(n, r)| Rank {
                user_id: s(r, "user_id"),
                xp: i(r, "xp"),
                level: i(r, "level"),
                messages: i(r, "messages"),
                position: offset + n as i64 + 1,
            })
            .collect())
    }

    pub async fn count(&self, gid: &str) -> anyhow::Result<i64> {
        Ok(self
            .db
            .scalar("SELECT COUNT(*) FROM levels WHERE guild_id=?", p![gid], 0.into())
            .await?
            .as_i64()
            .unwrap_or(0))
    }

    pub async fn reset(&self, gid: &str, uid: &str) -> anyhow::Result<()> {
        self.db.execute("DELETE FROM levels WHERE guild_id=? AND user_id=?", p![gid, uid]).await?;
        Ok(())
    }

    pub async fn set_reward(&self, gid: &str, level: i64, role_id: &str) -> anyhow::Result<()> {
        self.db
            .execute(
                "INSERT INTO level_rewards (guild_id,level,role_id) VALUES (?,?,?) ON CONFLICT(guild_id,level) DO UPDATE SET role_id=excluded.role_id",
                p![gid, level, role_id],
            )
            .await?;
        Ok(())
    }

    pub async fn remove_reward(&self, gid: &str, level: i64) -> anyhow::Result<bool> {
        Ok(self.db.execute("DELETE FROM level_rewards WHERE guild_id=? AND level=?", p![gid, level]).await? > 0)
    }

    /// (level, role id), lowest level first.
    pub async fn rewards(&self, gid: &str) -> anyhow::Result<Vec<(i64, String)>> {
        Ok(self
            .db
            .all("SELECT level, role_id FROM level_rewards WHERE guild_id=? ORDER BY level", p![gid])
            .await?
            .iter()
            .map(|r| (i(r, "level"), s(r, "role_id")))
            .collect())
    }
}

// -- economy --------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Wallet {
    pub user_id: String,
    pub balance: i64,
    pub bank: i64,
    pub daily_streak: i64,
}

impl Wallet {
    pub fn total(&self) -> i64 {
        self.balance + self.bank
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: i64,
    pub name: String,
    pub price: i64,
    pub description: String,
    pub role_id: Option<String>,
    pub stock: Option<i64>,
}

fn item(r: &Row) -> Item {
    Item {
        id: i(r, "id"),
        name: s(r, "name"),
        price: i(r, "price"),
        description: s(r, "description"),
        role_id: Some(s(r, "role_id")).filter(|x| !x.is_empty()),
        stock: opt_i(r, "stock"),
    }
}

/// Why a payment didn't happen.
#[derive(Debug, PartialEq)]
pub enum Money {
    /// Not enough: (needed, have).
    Short(i64, i64),
    NoSuchItem,
    SoldOut,
    Invalid,
}

impl std::fmt::Display for Money {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Money {}

#[derive(Clone)]
pub struct Economy {
    pub(crate) db: Db,
}

fn ensure(tx: &rusqlite::Transaction, g: &str, u: &str, start: i64) -> rusqlite::Result<()> {
    tx.execute("INSERT OR IGNORE INTO wallets (guild_id,user_id,balance) VALUES (?,?,?)", params![g, u, start])?;
    Ok(())
}

fn ledger(tx: &rusqlite::Transaction, g: &str, u: &str, amount: i64, reason: &str, at: i64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO transactions (guild_id,user_id,amount,reason,created_at) VALUES (?,?,?,?,?)",
        params![g, u, amount, reason, at],
    )?;
    Ok(())
}

fn balance(tx: &rusqlite::Transaction, g: &str, u: &str, col: &str) -> rusqlite::Result<i64> {
    tx.query_row(&format!("SELECT {col} FROM wallets WHERE guild_id=? AND user_id=?"), [g, u], |r| r.get(0))
        .optional()
        .map(|v| v.unwrap_or(0))
}

/// Run a money transaction: Ok(Ok(v)) done, Ok(Err(why)) refused (nothing changed), Err a database problem.
type Tx<T> = anyhow::Result<Result<T, Money>>;

impl Economy {
    pub async fn wallet(&self, gid: &str, uid: &str, start: i64) -> anyhow::Result<Wallet> {
        self.db
            .execute("INSERT OR IGNORE INTO wallets (guild_id,user_id,balance) VALUES (?,?,?)", p![gid, uid, start])
            .await?;
        let r = self
            .db
            .one("SELECT balance, bank, daily_streak FROM wallets WHERE guild_id=? AND user_id=?", p![gid, uid])
            .await?
            .unwrap_or_default();
        Ok(Wallet {
            user_id: uid.into(),
            balance: i(&r, "balance"),
            bank: i(&r, "bank"),
            daily_streak: i(&r, "daily_streak"),
        })
    }

    /// Add (or remove) cash. Refuses rather than going below zero. Returns the new cash balance.
    pub async fn adjust(&self, gid: &str, uid: &str, amount: i64, reason: &str, start: i64) -> Tx<i64> {
        let (g, u, why) = (gid.to_string(), uid.to_string(), reason.to_string());
        self.db
            .with_conn(move |c| {
                let tx = c.transaction()?;
                ensure(&tx, &g, &u, start)?;
                let have = balance(&tx, &g, &u, "balance")?;
                if have + amount < 0 {
                    return Ok(Err(Money::Short(-amount, have)));
                }
                tx.execute(
                    "UPDATE wallets SET balance=balance+? WHERE guild_id=? AND user_id=?",
                    params![amount, g, u],
                )?;
                ledger(&tx, &g, &u, amount, &why, now())?;
                tx.commit()?;
                Ok(Ok(have + amount))
            })
            .await
    }

    pub async fn transfer(&self, gid: &str, from: &str, to: &str, amount: i64, start: i64) -> Tx<()> {
        if amount <= 0 || from == to {
            return Ok(Err(Money::Invalid));
        }
        let (g, a, b) = (gid.to_string(), from.to_string(), to.to_string());
        self.db
            .with_conn(move |c| {
                let tx = c.transaction()?;
                ensure(&tx, &g, &a, start)?;
                ensure(&tx, &g, &b, start)?;
                let have = balance(&tx, &g, &a, "balance")?;
                if have < amount {
                    return Ok(Err(Money::Short(amount, have)));
                }
                tx.execute(
                    "UPDATE wallets SET balance=balance-? WHERE guild_id=? AND user_id=?",
                    params![amount, g, a],
                )?;
                tx.execute(
                    "UPDATE wallets SET balance=balance+? WHERE guild_id=? AND user_id=?",
                    params![amount, g, b],
                )?;
                let t = now();
                ledger(&tx, &g, &a, -amount, &format!("pay {b}"), t)?;
                ledger(&tx, &g, &b, amount, &format!("pay from {a}"), t)?;
                tx.commit()?;
                Ok(Ok(()))
            })
            .await
    }

    /// Cash <-> bank.
    pub async fn move_money(&self, gid: &str, uid: &str, amount: i64, to_bank: bool) -> Tx<()> {
        if amount <= 0 {
            return Ok(Err(Money::Invalid));
        }
        let (g, u) = (gid.to_string(), uid.to_string());
        let (src, dst) = if to_bank { ("balance", "bank") } else { ("bank", "balance") };
        self.db
            .with_conn(move |c| {
                let tx = c.transaction()?;
                let have = balance(&tx, &g, &u, src)?;
                if have < amount {
                    return Ok(Err(Money::Short(amount, have)));
                }
                tx.execute(
                    &format!("UPDATE wallets SET {src}={src}-?, {dst}={dst}+? WHERE guild_id=? AND user_id=?"),
                    params![amount, amount, g, u],
                )?;
                tx.commit()?;
                Ok(Ok(()))
            })
            .await
    }

    pub async fn leaderboard(&self, gid: &str, limit: i64) -> anyhow::Result<Vec<Wallet>> {
        Ok(self
            .db
            .all("SELECT user_id, balance, bank, daily_streak FROM wallets WHERE guild_id=? ORDER BY balance+bank DESC, user_id LIMIT ?", p![gid, limit])
            .await?
            .iter()
            .map(|r| Wallet { user_id: s(r, "user_id"), balance: i(r, "balance"), bank: i(r, "bank"), daily_streak: i(r, "daily_streak") })
            .collect())
    }

    pub async fn history(&self, gid: &str, uid: &str, limit: i64) -> anyhow::Result<Vec<Row>> {
        self.db
            .all("SELECT amount, reason, created_at FROM transactions WHERE guild_id=? AND user_id=? ORDER BY id DESC LIMIT ?", p![gid, uid, limit])
            .await
    }

    /// `Ok((paid, streak))`, or `Err(seconds to wait)` when it's too early.
    pub async fn claim_daily(
        &self,
        gid: &str,
        uid: &str,
        amount: i64,
        bonus: i64,
        cap: i64,
        start: i64,
    ) -> anyhow::Result<Result<(i64, i64), i64>> {
        let (g, u, t) = (gid.to_string(), uid.to_string(), now());
        self.db
            .with_conn(move |c| {
                let tx = c.transaction()?;
                ensure(&tx, &g, &u, start)?;
                let (at, streak): (i64, i64) = tx.query_row(
                    "SELECT daily_at, daily_streak FROM wallets WHERE guild_id=? AND user_id=?",
                    [&g, &u],
                    |r| Ok((r.get::<_, Option<i64>>(0)?.unwrap_or(0), r.get(1)?)),
                )?;
                let since = t - at;
                if at != 0 && since < DAY {
                    return Ok(Err(DAY - since));
                }
                let streak = if at != 0 && since < 2 * DAY { streak + 1 } else { 1 };
                let paid = amount + bonus * (streak - 1).min(cap);
                tx.execute(
                    "UPDATE wallets SET balance=balance+?, daily_at=?, daily_streak=? WHERE guild_id=? AND user_id=?",
                    params![paid, t, streak, g, u],
                )?;
                ledger(&tx, &g, &u, paid, "daily", t)?;
                tx.commit()?;
                Ok(Ok((paid, streak)))
            })
            .await
    }

    /// `Ok(paid)`, or `Err(seconds to wait)`.
    pub async fn claim_work(
        &self,
        gid: &str,
        uid: &str,
        low: i64,
        high: i64,
        cooldown: i64,
        start: i64,
    ) -> anyhow::Result<Result<i64, i64>> {
        let (g, u, t) = (gid.to_string(), uid.to_string(), now());
        let paid = rand::thread_rng().gen_range(low.min(high)..=high.max(low));
        self.db
            .with_conn(move |c| {
                let tx = c.transaction()?;
                ensure(&tx, &g, &u, start)?;
                let last = balance(&tx, &g, &u, "work_at")?;
                if last != 0 && t - last < cooldown {
                    return Ok(Err(cooldown - (t - last)));
                }
                tx.execute(
                    "UPDATE wallets SET balance=balance+?, work_at=? WHERE guild_id=? AND user_id=?",
                    params![paid, t, g, u],
                )?;
                ledger(&tx, &g, &u, paid, "work", t)?;
                tx.commit()?;
                Ok(Ok(paid))
            })
            .await
    }

    pub async fn add_item(
        &self,
        gid: &str,
        name: &str,
        price: i64,
        description: &str,
        role_id: Option<&str>,
        stock: Option<i64>,
    ) -> anyhow::Result<Item> {
        let id = self
            .db
            .insert(
                "INSERT INTO shop_items (guild_id,name,price,description,role_id,stock) VALUES (?,?,?,?,?,?)",
                p![gid, name, price, description, role_id, stock],
            )
            .await?;
        Ok(Item {
            id,
            name: name.into(),
            price,
            description: description.into(),
            role_id: role_id.map(String::from),
            stock,
        })
    }

    pub async fn remove_item(&self, gid: &str, name: &str) -> anyhow::Result<bool> {
        Ok(self.db.execute("DELETE FROM shop_items WHERE guild_id=? AND name=? COLLATE NOCASE", p![gid, name]).await?
            > 0)
    }

    pub async fn shop(&self, gid: &str) -> anyhow::Result<Vec<Item>> {
        Ok(self
            .db
            .all("SELECT * FROM shop_items WHERE guild_id=? ORDER BY price, name", p![gid])
            .await?
            .iter()
            .map(item)
            .collect())
    }

    /// Charge the buyer, take stock and add to the inventory, atomically.
    pub async fn buy(&self, gid: &str, uid: &str, name: &str, start: i64) -> Tx<Item> {
        let (g, u, n) = (gid.to_string(), uid.to_string(), name.to_string());
        self.db
            .with_conn(move |c| {
                let tx = c.transaction()?;
                let it = tx
                    .query_row("SELECT id, name, price, description, role_id, stock FROM shop_items WHERE guild_id=? AND name=? COLLATE NOCASE", [&g, &n], |r| {
                        Ok(Item {
                            id: r.get(0)?,
                            name: r.get(1)?,
                            price: r.get(2)?,
                            description: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                            role_id: r.get::<_, Option<String>>(4)?.filter(|x| !x.is_empty()),
                            stock: r.get(5)?,
                        })
                    })
                    .optional()?;
                let Some(it) = it else { return Ok(Err(Money::NoSuchItem)) };
                if it.stock.is_some_and(|s| s <= 0) {
                    return Ok(Err(Money::SoldOut));
                }
                ensure(&tx, &g, &u, start)?;
                let have = balance(&tx, &g, &u, "balance")?;
                if have < it.price {
                    return Ok(Err(Money::Short(it.price, have)));
                }
                tx.execute("UPDATE wallets SET balance=balance-? WHERE guild_id=? AND user_id=?", params![it.price, g, u])?;
                if it.stock.is_some() {
                    tx.execute("UPDATE shop_items SET stock=stock-1 WHERE id=?", [it.id])?;
                }
                tx.execute(
                    "INSERT INTO inventory (guild_id,user_id,item_id) VALUES (?,?,?) ON CONFLICT(guild_id,user_id,item_id) DO UPDATE SET quantity=quantity+1",
                    params![g, u, it.id],
                )?;
                ledger(&tx, &g, &u, -it.price, &format!("bought {}", it.name), now())?;
                tx.commit()?;
                Ok(Ok(it))
            })
            .await
    }

    pub async fn inventory(&self, gid: &str, uid: &str) -> anyhow::Result<Vec<(String, i64)>> {
        Ok(self
            .db
            .all("SELECT s.name, i.quantity FROM inventory i JOIN shop_items s ON s.id=i.item_id WHERE i.guild_id=? AND i.user_id=? ORDER BY s.name", p![gid, uid])
            .await?
            .iter()
            .map(|r| (s(r, "name"), i(r, "quantity")))
            .collect())
    }
}

// -- giveaways ------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Giveaway {
    pub id: i64,
    pub guild_id: String,
    pub channel_id: String,
    pub message_id: String,
    pub host_id: String,
    pub prize: String,
    pub winners: i64,
    pub ends_at: i64,
    pub ended: bool,
}

fn giveaway(r: &Row) -> Giveaway {
    Giveaway {
        id: i(r, "id"),
        guild_id: s(r, "guild_id"),
        channel_id: s(r, "channel_id"),
        message_id: s(r, "message_id"),
        host_id: s(r, "host_id"),
        prize: s(r, "prize"),
        winners: i(r, "winners"),
        ends_at: i(r, "ends_at"),
        ended: i(r, "ended") != 0,
    }
}

#[derive(Clone)]
pub struct Giveaways {
    pub(crate) db: Db,
}

impl Giveaways {
    pub async fn create(
        &self,
        gid: &str,
        channel: &str,
        host: &str,
        prize: &str,
        winners: i64,
        ends_at: i64,
    ) -> anyhow::Result<Giveaway> {
        let id = self
            .db
            .insert(
                "INSERT INTO giveaways (guild_id,channel_id,host_id,prize,winners,ends_at) VALUES (?,?,?,?,?,?)",
                p![gid, channel, host, prize, winners, ends_at],
            )
            .await?;
        Ok(Giveaway {
            id,
            guild_id: gid.into(),
            channel_id: channel.into(),
            message_id: String::new(),
            host_id: host.into(),
            prize: prize.into(),
            winners,
            ends_at,
            ended: false,
        })
    }
    pub async fn set_message(&self, id: i64, mid: &str) -> anyhow::Result<()> {
        self.db.execute("UPDATE giveaways SET message_id=? WHERE id=?", p![mid, id]).await?;
        Ok(())
    }
    pub async fn get(&self, id: i64) -> anyhow::Result<Option<Giveaway>> {
        Ok(self.db.one("SELECT * FROM giveaways WHERE id=?", p![id]).await?.as_ref().map(giveaway))
    }
    pub async fn by_message(&self, mid: &str) -> anyhow::Result<Option<Giveaway>> {
        Ok(self.db.one("SELECT * FROM giveaways WHERE message_id=?", p![mid]).await?.as_ref().map(giveaway))
    }
    pub async fn active(&self, gid: &str) -> anyhow::Result<Vec<Giveaway>> {
        Ok(self
            .db
            .all("SELECT * FROM giveaways WHERE guild_id=? AND ended=0 ORDER BY ends_at", p![gid])
            .await?
            .iter()
            .map(giveaway)
            .collect())
    }
    pub async fn recent(&self, gid: &str, limit: i64) -> anyhow::Result<Vec<Giveaway>> {
        Ok(self
            .db
            .all("SELECT * FROM giveaways WHERE guild_id=? ORDER BY id DESC LIMIT ?", p![gid, limit])
            .await?
            .iter()
            .map(giveaway)
            .collect())
    }
    pub async fn entry_count(&self, id: i64) -> anyhow::Result<i64> {
        Ok(self
            .db
            .scalar("SELECT COUNT(*) FROM giveaway_entries WHERE giveaway_id=?", p![id], 0.into())
            .await?
            .as_i64()
            .unwrap_or(0))
    }
    pub async fn due(&self, at: i64) -> anyhow::Result<Vec<Giveaway>> {
        Ok(self
            .db
            .all("SELECT * FROM giveaways WHERE ended=0 AND ends_at<=?", p![at])
            .await?
            .iter()
            .map(giveaway)
            .collect())
    }
    pub async fn enter(&self, id: i64, uid: &str) -> anyhow::Result<bool> {
        Ok(self
            .db
            .execute("INSERT OR IGNORE INTO giveaway_entries (giveaway_id,user_id) VALUES (?,?)", p![id, uid])
            .await?
            > 0)
    }
    pub async fn leave(&self, id: i64, uid: &str) -> anyhow::Result<()> {
        self.db.execute("DELETE FROM giveaway_entries WHERE giveaway_id=? AND user_id=?", p![id, uid]).await?;
        Ok(())
    }
    pub async fn entries(&self, id: i64) -> anyhow::Result<Vec<String>> {
        Ok(self
            .db
            .all("SELECT user_id FROM giveaway_entries WHERE giveaway_id=? ORDER BY rowid", p![id])
            .await?
            .iter()
            .map(|r| s(r, "user_id"))
            .collect())
    }
    /// Mark ended (once) and draw winners. Empty if it already ended or nobody entered.
    pub async fn finish(&self, id: i64) -> anyhow::Result<Vec<String>> {
        let pool = self
            .db
            .with_conn(move |c| {
                let tx = c.transaction()?;
                let winners: Option<i64> = tx
                    .query_row("SELECT winners FROM giveaways WHERE id=? AND ended=0", [id], |r| r.get(0))
                    .optional()?;
                let Some(n) = winners else { return Ok(None) };
                tx.execute("UPDATE giveaways SET ended=1 WHERE id=?", [id])?;
                let mut st = tx.prepare("SELECT user_id FROM giveaway_entries WHERE giveaway_id=?")?;
                let pool: Vec<String> = st.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                drop(st);
                tx.commit()?;
                Ok(Some((n, pool)))
            })
            .await?;
        let Some((n, mut pool)) = pool else { return Ok(vec![]) };
        pool.shuffle(&mut rand::thread_rng());
        pool.truncate(n.max(0) as usize);
        Ok(pool)
    }
    pub async fn cancel(&self, id: i64) -> anyhow::Result<bool> {
        Ok(self.db.execute("UPDATE giveaways SET ended=1 WHERE id=? AND ended=0", p![id]).await? > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_curve_matches_python() {
        assert_eq!(xp_for_level(1), 100);
        assert_eq!(xp_for_level(2), 255);
        assert_eq!(xp_for_level(5), 1150);
        assert_eq!(level_for_xp(254), 1);
        assert_eq!(level_for_xp(255), 2);
    }

    #[tokio::test]
    async fn levels_economy_giveaways() {
        let db = Db::memory().await.unwrap();
        let l = Levels { db: db.clone() };
        let (r, up) = l.award("g", "u", 150, 150, 60.0).await.unwrap().unwrap();
        assert!(up && r.level == 1 && r.xp == 150);
        assert!(l.award("g", "u", 150, 150, 60.0).await.unwrap().is_none(), "cooldown");
        assert_eq!(l.rank("g", "u").await.unwrap().messages, 2);
        assert_eq!(l.add_xp("g", "u", -9999).await.unwrap().xp, 0, "never below zero");

        let e = Economy { db: db.clone() };
        assert_eq!(e.adjust("g", "a", 100, "test", 0).await.unwrap(), Ok(100));
        assert_eq!(e.adjust("g", "a", -500, "test", 0).await.unwrap(), Err(Money::Short(500, 100)));
        assert_eq!(e.transfer("g", "a", "b", 40, 0).await.unwrap(), Ok(()));
        assert_eq!(e.wallet("g", "b", 0).await.unwrap().balance, 40);
        assert_eq!(e.transfer("g", "a", "a", 1, 0).await.unwrap(), Err(Money::Invalid));
        assert_eq!(e.move_money("g", "a", 50, true).await.unwrap(), Ok(()));
        assert_eq!(
            e.wallet("g", "a", 0).await.unwrap(),
            Wallet { user_id: "a".into(), balance: 10, bank: 50, daily_streak: 0 }
        );
        let (paid, streak) = e.claim_daily("g", "a", 100, 10, 5, 0).await.unwrap().unwrap();
        assert_eq!((paid, streak), (100, 1));
        assert!(e.claim_daily("g", "a", 100, 10, 5, 0).await.unwrap().is_err());
        e.add_item("g", "VIP", 50, "shiny", None, Some(1)).await.unwrap();
        assert_eq!(e.buy("g", "a", "vip", 0).await.unwrap().unwrap().name, "VIP");
        assert_eq!(e.buy("g", "a", "vip", 0).await.unwrap(), Err(Money::SoldOut));
        assert_eq!(e.buy("g", "a", "nope", 0).await.unwrap(), Err(Money::NoSuchItem));
        assert_eq!(e.inventory("g", "a").await.unwrap(), vec![("VIP".to_string(), 1)]);

        let gw = Giveaways { db };
        let g = gw.create("g", "c", "h", "Prize", 2, 0).await.unwrap();
        for u in ["x", "y", "z"] {
            gw.enter(g.id, u).await.unwrap();
        }
        assert_eq!(gw.due(1).await.unwrap().len(), 1);
        assert_eq!(gw.finish(g.id).await.unwrap().len(), 2);
        assert!(gw.finish(g.id).await.unwrap().is_empty(), "only once");
    }
}

/// Wins, draws and scores per game (Python `GameStatsStore`).
#[derive(Clone)]
pub struct GameStats {
    pub(crate) db: Db,
}

impl GameStats {
    pub async fn record(
        &self,
        gid: &str,
        uid: &str,
        game: &str,
        won: bool,
        drawn: bool,
        score: i64,
    ) -> anyhow::Result<()> {
        self.db
            .execute(
                "INSERT INTO game_stats (guild_id,user_id,game,played,won,drawn,score) VALUES (?,?,?,1,?,?,?) \
                 ON CONFLICT(guild_id,user_id,game) DO UPDATE SET played=played+1, won=won+excluded.won, \
                 drawn=drawn+excluded.drawn, score=score+excluded.score",
                p![gid, uid, game, won as i64, drawn as i64, score],
            )
            .await?;
        Ok(())
    }
    pub async fn for_user(&self, gid: &str, uid: &str) -> anyhow::Result<Vec<Row>> {
        self.db
            .all(
                "SELECT game, played, won, drawn, score FROM game_stats WHERE guild_id=? AND user_id=? ORDER BY game",
                p![gid, uid],
            )
            .await
    }
    pub async fn leaderboard(&self, gid: &str, game: &str, limit: i64) -> anyhow::Result<Vec<Row>> {
        self.db
            .all(
                "SELECT user_id, played, won, drawn, score FROM game_stats WHERE guild_id=? AND game=? ORDER BY won DESC, score DESC, user_id LIMIT ?",
                p![gid, game, limit],
            )
            .await
    }
}
