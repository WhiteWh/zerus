# Several Z.ai Coding Plan keys on one computer

Reviewed 2026-12-13. This design amends [deliveries 1 and 2](2026-12-11-zai-coding-plan-usage-design.md).
The [implementation plan](../plans/2026-12-13-zai-usage-several-keys.md) lists the checks.

## Interaction

Accounts ends with **Subscriptions**, one row per saved key in insertion order.
The header offers **Add key** while a filtered computer has room. It prefers
the first online candidate and names the destination in the dialog. The Plan
field offers each eligible plan and computer once, using the catalog name. A
single destination is read-only. Changing the destination clears all inputs
and requests a fresh handle and account list. The plan, key source and
session limit pickers use the same themed dropdown as Settings. Filtering
by computer targets a particular machine. An offline candidate cannot be edited.
On success select and focus the exact new row returned by the writer, regardless
of whether the catalog or the reply arrives first. Preserve subsequent navigation.

The person can paste a key or select a local Claude profile in the same dialog,
including for the first key. Import proposes the profile label and permits an
edit. Switching to import clears any pasted key and removes the password field.
Already saved profiles stay visible but disabled. Only an explicit save copies
a key. This is a one-time copy on the target computer. Later profile changes do
not update it. Replace always requires a fresh paste. Remove identifies the
copy and explains what happens to the default.

Each row shows the label, tier, machine and quota meters. An unnamed key among
several appends four characters from the end of the public credential marker to
the plan name. The marker is the first 16 hexadecimal digits of SHA-256. No
characters from the token are used for identification.

## OpenCode

The provider of the session's current model must be `zai-coding-plan`, confirmed
by the existing OpenCode 2 session and directory check. Zerus never reads the
OpenCode credential store. It cannot infer which token OpenCode spends.
All controls here choose **which limits to show**. None changes authentication.

One saved key is automatically the computer default. Adding more keeps that
choice. The details of another key offer a direct action to change the default.
Return focus to the selected row before the action disappears. Removing the
default with multiple remaining keys leaves it unset. Without a choice there
are no plan meters.

OpenCode conversations on the same computer may use different keys. When the
verified session has alternatives, the desktop footer offers the computer
default and each saved key. The override stays on the viewing device, keyed
by computer and conversation ID, falling back to run ID when the conversation
is unavailable. Store only opaque IDs, up to 512 explicit choices. Clearing a
choice follows the computer default again. A removed selection shows no other
key's windows. A live replacement keeps the key ID but changes the marker.

The session inspect reads one private snapshot for both the alternatives and
the requested key. It projects safe metadata after the cache write. Neither
the generic account status nor the phone's launch catalog receives the chooser.
Session usage slots distinguish the override and run, so a late reply for the
default cannot populate an explicitly selected key.

## Store and migration

The target computer's `hgs` owns the private store outside all profile homes.
The old `keys/usage/zai.json` remains readable as the chosen singleton
`legacy` until the first successful write. The writer atomically publishes
`keys/usage/zai.v2.json`, syncs it, then removes the migrated singleton.
For example, the new shape for one key is

```json
{"keys":[{"id":"9f2c41a7b0e3","api_key":"…","label":"Work"}],"opencode":"9f2c41a7b0e3"}
```

The new store stays authoritative even when empty. A downgraded writer can
only edit its own singleton. Those later changes are not merged on upgrade.
This avoids two-way synchronization and prevents both erasure and resurrection.

New IDs are 12 random lowercase hexadecimal characters. Replace preserves the
ID and position. The store accepts at most 16 keys and 8 KiB encoded, with
unique IDs and credential fingerprints. Reject malformed or insecure data,
duplicates, a dangling default and oversized stores. Never repair damage on
Add. Only an unqualified explicit removal can clear a damaged regular file.
Preserve existing private-file rules, fixed HTTPS endpoint, cache cooldowns,
verification before save, and the ban on including tokens in output or argv.

## Protocol and compatibility

See the [command reference](../../reference.md) for user-facing forms. The
catalog supplies an empty source row when no key is saved and one row per key
otherwise. Every new row has `key_count`, including zero. The desktop uses this
capability signal to distinguish single-key peers. It keeps two-part row IDs for
older or empty rows and appends the key ID as a third part for saved entries.
The reserved third part `new` targets an addition. A new key's ID comes from
`saved_key_id` on a successful write.

The host captures the row and its credential from one catalog. It keeps a
bounded queue of single-use handles, pins machine identity and catalog revision,
and rechecks the fresh listing. A multi-key edit sends `usage-key --multi VERB`.
This prefix makes an older executable reject the operation even if it would
ignore trailing options. The writer checks `--expect` for existing entries under
the account lock. Add cannot replace another key.

Import uses the Claude route already used by inspection. Only Claude settings
with authority `api.z.ai` and a usable token qualify. Visible managed and native
profiles appear in the picker. Hidden profiles can only be named by ID in the
CLI. The public picker returns ID, label and saved status. The native host
requests `--with-bindings` and retains each offered credential outside the
renderer. `--expect-account` guards against rotation of settings independently
of the catalog. The desktop accepts exactly one of a pasted key or an offered
account on Add. A CLI import is an explicit ordinary local copy with no
separate proof of a UI click. No credential passes through the agent.

Usage reads share the existing concurrency limit. A subscription slot includes
the key ID. The reply must match the requested ID, source and current marker.
Replacing a credential drops queued work and stale cached windows. A late reply
releases only its own slot. Removing a key drops its scheduled reads. Older
catalogs retain single-key calls and no picker. An older client can still use
the original unqualified commands on the default.

## Review decisions

The original proposal assumed a downgrade could overwrite the store and all
OpenCode sessions would share a single quota. The owner confirmed downgrade
protection and asked us to account for different OpenCode sessions. The
separate authoritative store and optional footer override address these cases.
The owner's saved-keys-only rule, native profile support and explicit hidden
profile access apply. Importing a key never edits an agent's configuration.
