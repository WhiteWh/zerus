#!/usr/bin/env python3
"""Private account-edit fixture. Never reads hgs state or credentials."""
import hashlib
import json
import sys
from pathlib import Path

root = Path(__file__).parent
args = sys.argv[1:]
with (root / "calls.jsonl").open("a") as log:
    log.write(json.dumps(args) + "\n")
if args[0].startswith("@"):
    assert args.pop(0) == "@studio"
assert args[:2] == ["--expect-machine", "11111111-1111-4111-8111-111111111111"]
assert args[2] == "account"
catalog = json.loads((root / "catalog.json").read_text())
if args[3] == "ls":
    # As the real CLI: `--provider P` lists only P's rows, same revision.
    if "--provider" in args:
        provider = args[args.index("--provider") + 1]
        for key in ("profiles", "removed_profiles"):
            if key in catalog:
                catalog[key] = [p for p in catalog[key] if p["provider"] == provider]
    print(json.dumps(catalog))
    sys.exit()
if args[3] == "usage-key":
    # As the real CLI: the key arrives on stdin and is never in argv, and it
    # lives outside accounts.json, so the catalog revision does not move. Only
    # the row's `key_saved` tells that a key was saved or removed meanwhile.
    if (root / "usage-key-refuses").exists():
        # As the real CLI when Z.ai answers no plan for the key: nothing is
        # saved and the row is left as it was.
        print("Z.ai did not report a GLM Coding Plan for this key.", file=sys.stderr)
        sys.exit(1)
    if args[4] == "accounts":
        assert args[5] == "zai" and "--json" in args
        assert "--with-bindings" in args
        print(json.dumps([{"id": "managed", "label": "Managed", "saved": False, "credential": "aaaa7777eeee1111"},
                          {"id": "duplicate", "label": "Already added", "saved": True, "credential": "7777aaaa3333ffff"}]))
        sys.exit()
    if args[4] == "--multi":
        assert args[6] == "zai"
        assert args[args.index("--revision") + 1] == catalog["revision"]
        op, target = args[5], args[args.index("--key") + 1]
        rows = [r for r in catalog["subscriptions"] if r["key_saved"]]
        catalog.pop("saved_key_id", None)
        if target == "new":
            assert op == "set" and "--expect" not in args
            row = dict(id="zai", key_id=f"{len(rows) + 1:012x}", key_saved=True,
                       name="Z.ai GLM Coding Plan", opencode=not rows)
            rows.append(row)
        else:
            row = next(r for r in rows if r["key_id"] == target)
            assert row["usage_binding"]["credential"] == args[args.index("--expect") + 1]
        if op == "set":
            if "--from-account" in args:
                assert args[args.index("--from-account") + 1] == "managed"
                assert "--json" not in args
                assert args[args.index("--expect-account") + 1] == "aaaa7777eeee1111"
                label, key = args[args.index("--label") + 1], "synthetic-profile"
            else:
                body = json.load(sys.stdin)
                label, key = body["label"], body["api_key"]
            row.update(label=label, usage_binding={"source": "zai",
                       "credential": hashlib.sha256(key.encode()).hexdigest()[:16]})
            catalog["saved_key_id"] = row["key_id"]
        elif op == "use":
            for entry in rows:
                entry["opencode"] = entry is row
        else:
            assert op == "rm"
            rows.remove(row)
        for entry in rows:
            entry["key_count"] = len(rows)
            if len(rows) == 1:
                entry["opencode"] = True
        catalog["subscriptions"] = rows or [{"id": "zai", "key_count": 0, "key_saved": False}]
        (root / "catalog.json").write_text(json.dumps(catalog))
        print(json.dumps(catalog))
        sys.exit()
    row = next(p for p in catalog["subscriptions"] if p["id"] == args[5])
    assert args[args.index("--revision") + 1] == catalog["revision"]
    if args[4] == "set":
        assert "--json" in args
        body = json.load(sys.stdin)
        assert body["api_key"] == "fixture-secret"
        # The saved key's marker, as the real CLI prints it: the first 16
        # hexadecimal characters of the SHA-256 of the key.
        row.update(key_saved=True, label=body.get("label", ""),
            usage_binding={"source": "zai", "credential": hashlib.sha256(body["api_key"].encode()).hexdigest()[:16]})
    else:
        # As the real CLI: a key that is already gone is no error either.
        assert args[4] == "rm"
        row.update(key_saved=False)
        row.pop("label", None)
        row.pop("usage_binding", None)
    (root / "catalog.json").write_text(json.dumps(catalog))
    print(json.dumps(catalog))
    sys.exit()
if args[3] == "add":
    assert args[args.index("--revision")+1] == catalog["revision"]
    profile={"id":args[4],"provider":args[args.index("--provider")+1],"label":args[args.index("--label")+1],"home":"/accounts/new","auth_revision":"new","installed":True}
    catalog["profiles"].append(profile)
elif args[3] == "restore":
    profile=next(p for p in catalog["removed_profiles"] if p["id"]==args[4])
else:
    profile = next(p for p in catalog["profiles"] if p["id"] == args[4])
if args[3] == "model-settings":
    print(json.dumps({"account_id": profile["id"], "provider": profile["provider"], "revision": catalog["revision"],
        # A row may carry its own synthetic model list; otherwise one model.
        "models": profile.get("models", [{"id": "model-a", "label": "Example model", "effort_options": ["low", "high"]}]),
        # As the real CLI (src/accounts/model_defaults.rs effort_supported): Kimi keeps effort native.
        "effort_supported": profile["provider"] in ("codex", "claude", "dsh"), "defaults": profile.get("model_defaults", {"model": "", "effort": ""}),
        "provider_defaults": {"model": "model-a", "effort": "low"}}))
    sys.exit()
assert args[args.index("--revision") + 1] == catalog["revision"]
if args[3] == "add":
    pass
elif args[3] == "restore":
    catalog["removed_profiles"].remove(profile);catalog["profiles"].append(profile)
elif args[3] == "set-key":
    body=json.load(sys.stdin);assert body["api_key"]=="fixture-secret"
    profile["label"]=body.get("label",profile["label"])
elif args[3] == "rename":
    profile["label"] = args[args.index("--label") + 1]
elif args[3] == "default":
    profile["is_default"] = True
elif args[3] == "rm":
    catalog.setdefault("removed_profiles", []).append(profile)
    catalog["profiles"].remove(profile)
elif args[3] == "permissions":
    mode = args[args.index("--mode") + 1]
    assert mode in ("provider", "bypass", "default")
    if "--expect-scope" in args and profile.get("permission_scope", "account") != args[args.index("--expect-scope") + 1]:
        print("Permissions on this account changed between shared and per computer. Refresh before saving.", file=sys.stderr)
        sys.exit(1)
    profile["permission_mode"] = mode
elif args[3] == "permission-scope":
    scope = args[args.index("--scope") + 1]
    assert scope in ("account", "computer")
    profile["permission_scope"] = scope
    # As the real CLI: the scope lives beside accounts.json, so the catalog
    # revision does not change.
    (root / "catalog.json").write_text(json.dumps(catalog))
    print(json.dumps(catalog))
    sys.exit()
elif args[3] == "mark":
    # As the real CLI: marks live beside accounts.json; --if-unset fills
    # only what the computer has no value for.
    mark = profile.setdefault("mark", {"color": None, "emoji": None})
    for field in ("color", "emoji"):
        value = args[args.index("--" + field) + 1]
        if "--if-unset" in args and mark[field]:
            continue
        mark[field] = None if value == "none" else value
    (root / "catalog.json").write_text(json.dumps(catalog))
    print(json.dumps(catalog))
    sys.exit()
elif args[3] == "model-defaults":
    model, effort = args[args.index("--model") + 1], args[args.index("--effort") + 1]
    assert (not model and not effort) or (model == "model-a" and effort in ("", "low", "high"))
    profile["model_defaults"] = {"model": model, "effort": effort}
    # A test hook: another desktop keeps this profile's permissions per
    # computer right after the model is saved.
    if (root / "scope-after-model").exists():
        profile["permission_scope"] = "computer"
else:
    raise AssertionError(args)
catalog["revision"] = "r" + str(int(catalog["revision"][1:]) + 1)
(root / "catalog.json").write_text(json.dumps(catalog))
if (root / "uncertain").exists():
    print("Synthetic uncertain result", file=sys.stderr)
    sys.exit(7)
print(json.dumps(catalog))
