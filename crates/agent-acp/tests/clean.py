"""Makes the recordings in `recordings/` from the raw ones of 2026-12-26 (`.local/probe`, not in Git), with nothing real left in them.
Run from the repo's root: python crates/agent-acp/tests/clean.py"""
import json, re
SRC, DST = ".local/probe/", "crates/agent-acp/tests/recordings/"
KEEP = {"default", "grok-4.7", "composer-2.5", "claude-opus-5-6"}
UUID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
SMALL = {"_meta"}  # of these only what the plug-in may look at is kept
META = {"promptId", "sendNow", "headless", "messageId", "isReplay", "agentVersion", "defaultAuthMethodId", "x.ai/tool", "totalTokens", "modelId", "usage", "totalContextTokens", "reasoningEfforts", "x.ai/session/turns/list", "toolNotRun", "cancellationCategory", "cancelTrigger"}
ids = {}
def word(s):
    s = UUID.sub(lambda m: ids.setdefault(m[0], f"00000000-0000-4000-8000-{len(ids) + 1:012d}"), s)
    return re.sub(r"(?i)[a-z]:[\\/]+Loafinity[\\/]+\.local[\\/]+probe[\\/]+\w+", lambda m: r"C:\work\demo", s)
def clean(o, key=""):
    if isinstance(o, dict): return {k: clean(v, k) for k, v in o.items() if key not in SMALL or k in META}
    if isinstance(o, list):
        if key == "availableCommands": return []
        if key == "announcements": return []
        if key in ("availableModels", "options"): o = [x for x in o if len(o) < 20 or (x.get("modelId") or x.get("value")) in KEEP]
        return [clean(x, key if key == "" else "item") for x in o]
    if key == "usedPercent": return 12.5
    if key == "plan": return "Some Plan"
    if key.endswith("Ms") or key == "gen": return 1700000000000
    return word(o) if isinstance(o, str) else o
def write(name, lines):
    ids.clear()
    with open(DST + name + ".jsonl", "w", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps({"kind": "started", "pid": 1}) + "\n")
        for l in lines:
            l = json.loads(l); m = clean(json.loads(l["in"]) if "in" in l else l["out"]); t = json.dumps(m, ensure_ascii=False, separators=(",", ":"))
            f.write(json.dumps({"kind": "in", "line": t} if "in" in l else {"kind": "out", "id": f"line-{m.get('id', 'none')}", "line": t}, ensure_ascii=False) + "\n")
read = lambda n: open(SRC + n + ".log.jsonl", encoding="utf-8").read().splitlines()
write("approve_and_queue", read("gA"))
two = read("gB"); at = [i for i, l in enumerate(two) if '"method": "initialize"' in l and '"out"' in l]
write("killed_while_asking", two[at[1]:])
write("load_and_deny", read("gB2"))
write("stop_and_send_now", read("gC"))
write("signed_out", read("grok1"))
