# Porting status

What the Rust Vectiq does today, compared with the Python one. A module that isn't ported yet is simply not loaded, even if it is switched on in `config.yaml`.

| Area | Status |
| --- | --- |
| `config.yaml`, `.env`, dashboard-saved settings | ✅ same format, same defaults |
| Database (`vectiq.db`, 11 migrations) | ✅ shared with the Python bot |
| Commands, checks, error replies, `!help` | ✅ |
| Core (`ping`, `about`, `help`, `modules`, `stats`) | ✅ |
| Moderation, ban appeals, command limits | ⏳ next |
| Onboarding, verification, welcome, roles | ⏳ |
| Leveling, economy, giveaways, games, tickets | ⏳ |
| Security cam, updates, restore points, webhooks | ⏳ |
| Web dashboard | ⏳ |
| Marketplace modules (Fable, Kitsune, Quantum, Run code, Visual Novel, …) | ⏳ |
