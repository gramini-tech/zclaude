#!/usr/bin/env python3
"""The provider table: models.dev's api.json made into rows cdeck reads (rust/assets/providers.json).

One row per provider: its id, name, base URL (with `{placeholders}` asked at sign-in), the dialect it
speaks, the ways in, and its quirks as data. No model, price or limit is written here; those come from
the models.dev file the daemon keeps (providers/keyed/models.rs).

    python3 rust/bench/providers.py                   fetch, write the table, print the report
    python3 rust/bench/providers.py --source FILE     the same from a saved api.json
    python3 rust/bench/providers.py --check --source FILE
                                                     exit 1 when the committed table is not what
                                                     the saved source and the overrides would give
    python3 rust/bench/providers.py --self-test       the rules, on a small made-up source

A provider gets a row when its adapter says which dialect it speaks (ADAPTERS), or its base URL has
the shape of an OpenAI-compatible API. A model that the source has on another dialect than its provider's
becomes a rule by the start of its id, so that a newer model of the same family goes the same way; a
rule never leads to another host than the provider's. The rest get their row by hand in providers.overrides.json,
each with the note of where it was checked. A provider that gets neither is listed in the report with
the reason and gets no row. A row that is malformed (no dialect, no way in, a field the table does not
read) keeps the whole table from being written and the script exits non-zero.

--check never reads the network: it needs --source, so a commit hook cannot.
"""

import argparse
import datetime
import json
import re
import sys
import urllib.error
import urllib.request
from collections import Counter, OrderedDict
from pathlib import Path

ROOT = Path(__file__).resolve().parent
SOURCE_URL = "https://models.dev/api.json"
OVERRIDES = ROOT / "providers.overrides.json"
TABLE = ROOT.parent / "assets" / "providers.json"
USER_AGENT = "cdeck"

# Rows of the source that are another way to a provider which has its row.
SAME = {"google-vertex-anthropic": "google-vertex", "azure-cognitive-services": "azure"}

# Providers a built-in driver serves: dropped, so an account has one path.
BUILT_IN = {"anthropic", "zai-coding-plan", "google", "local"}

# What the source calls by the name of a built-in driver, and is another account: its key pays by the token.
RENAMED = {"zai": ("zai-api", "Z.AI API")}

DIALECTS = ("messages", "chat", "responses", "interactions", "listed")
WAYS = ("key", "env", "command", "sigv4", "exchange", "device", "browser")

# models.dev's adapter (`npm`) to the dialect it speaks. An adapter that is not here is judged by
# the shape of its base URL.
ADAPTERS = {
    "@ai-sdk/anthropic": "messages",
    "@ai-sdk/openai": "responses",
    "@ai-sdk/openai-compatible": "chat",
    "@openrouter/ai-sdk-provider": "chat",
    "@ai-sdk/gateway": "chat",
    "@ai-sdk/groq": "chat",
    "@ai-sdk/cerebras": "chat",
    "@ai-sdk/deepinfra": "chat",
    "@ai-sdk/fireworks": "chat",
    "@ai-sdk/mistral": "chat",
    "@ai-sdk/perplexity": "chat",
    "@ai-sdk/togetherai": "chat",
    "@ai-sdk/xai": "chat",
    "@ai-sdk/alibaba": "chat",
}
# What a model's `shape` says of its dialect, over its adapter.
SHAPES = {"responses": "responses", "completions": "chat"}
# The addresses that the adapters hold themselves, so that the source gives none (read on 25 Dec 2026 in
# vercel/ai packages/*/src/*-provider.ts, OpenCode packages/ai/src/providers/venice.ts and the README of
# saladtechnologies/ai-sdk-provider; Vercel's and AIHubMix's as the source has them at some models).
ADDRESSES = {
    "@ai-sdk/cerebras": "https://api.cerebras.ai/v1",
    "@ai-sdk/deepinfra": "https://api.deepinfra.com/v1/openai",
    "@ai-sdk/gateway": "https://ai-gateway.vercel.sh/v1",
    "@ai-sdk/groq": "https://api.groq.com/openai/v1",
    "@ai-sdk/mistral": "https://api.mistral.ai/v1",
    "@ai-sdk/perplexity": "https://api.perplexity.ai",
    "@ai-sdk/togetherai": "https://api.together.xyz/v1",
    "@aihubmix/ai-sdk-provider": "https://aihubmix.com/v1",
    "@saladtechnologies-oss/ai-sdk-provider": "https://ai.salad.cloud/v1",
    "venice-ai-sdk-provider": "https://api.venice.ai/api/v1",
}

# The path an OpenAI-compatible API is served under.
OPENAI_SHAPE = re.compile(
    r"(/v\d+[a-z0-9]*|/openai(/v\d+)?|/v\d+/openai|/compatible(/v\d+)?|/compatibility(/v\d+)?"
    r"|/api/paas/v\d+|/inference|/serving-endpoints*)$"
)
LOCAL_HOSTS = {"localhost", "127.0.0.1", "0.0.0.0", "[::1]", "host.docker.internal"}
ID = re.compile(r"^[a-z0-9][a-z0-9._-]*$")
PLACEHOLDER = re.compile(r"\{([a-z][a-z0-9_]*)\}")
# Upper-case, a digit allowed first (models.dev names one `302AI_API_KEY`).
ENV_NAME = re.compile(r"^[A-Z0-9][A-Z0-9_]*$")
# How a short-lived token is had for a key: as a bearer at a token URL, in a form body, or with the
# two fields of a pasted JSON key as Basic authentication (keyed/command.rs).
TOKEN_STYLES = ("bearer", "body", "basic-json")

ROW_FIELDS = (
    "id", "name", "base", "dialect", "how", "env", "command", "token", "device", "browser",
    "key_header", "bearer_when", "headers", "path", "stream_path", "query", "models", "offers", "drop",
    "set", "limit_field", "fill", "defaults", "aws", "claude",
    "catalogue", "listed", "note",
)


class Refused(Exception):
    """The table cannot be written; the message says what to change."""


# ---------------------------------------------------------------------------------------
# Reading the source.


def fetch(url):
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT, "Accept": "application/json"})
    with urllib.request.urlopen(request, timeout=120) as answer:  # noqa: S310 (the URL is the constant above)
        return answer.read().decode("utf-8")


def text(value):
    """models.dev writes a name either as a string or as a table by language."""
    if isinstance(value, dict):
        return text(value.get("en") or next(iter(value.values()), ""))
    return value.strip() if isinstance(value, str) else ""


def base_url(value):
    """`https://${x}.host/v1` and `https://$x.host/v1` as `https://{x}.host/v1`."""
    if not isinstance(value, str):
        return ""
    url = re.sub(r"\$\{([A-Za-z0-9_]+)\}", r"{\1}", value.strip())
    return re.sub(r"\$([A-Za-z_][A-Za-z0-9_]*)", r"{\1}", url).rstrip("/")


def address(provider):
    """A provider's base URL: the source's, else the one its adapter holds."""
    return base_url(provider.get("api")) or ADDRESSES.get(provider.get("npm") or "", "")


def asked(provider_id, base, env):
    """The base with its variables as what an account is asked for, and which variable fills which."""
    own = provider_id.upper().replace("-", "_") + "_"
    fill = OrderedDict()
    for name in re.findall(r"\{([A-Z][A-Z0-9_]*)\}", base):
        field = (name[len(own):] if name.startswith(own) else name).lower()
        base = base.replace("{" + name + "}", "{" + field + "}")
        fill[name] = field
    return base, fill, [name for name in env if name not in fill]


def way_of(model, provider):
    """How one model is reached, where that is not its provider's way: (dialect, base or None)."""
    says = model.get("provider") or {}
    dialect = SHAPES.get(says.get("shape") or "") or ADAPTERS.get(says.get("npm") or "")
    if not dialect:
        return None
    base, own = base_url(says.get("api")), address(provider)
    if base and host_of(base) != host_of(own):
        return None  # A key goes to its provider's host and to no other.
    return dialect, (base if base != own else "") or None


def rules_of(provider, dialect):
    """The rules by the start of a model's id, from every model of the source that can work with tools."""
    default, ways = (dialect, None), {}
    for model_id, model in (provider.get("models") or {}).items():
        if model.get("tool_call") is not False:
            ways[model_id] = way_of(model, provider) or default
    found = OrderedDict()

    def walk(start, ids, inherited):
        here = {ways[one] for one in ids}
        if len(here) > 1 and start in ids and ways[start] != inherited:
            # An id that others go on from: theirs are the longer starts, which win.
            inherited = ways[start]
            found.setdefault(inherited, []).append(start)
        elif len(here) == 1:
            if (only := here.pop()) != inherited:
                found.setdefault(only, []).append(start)
            return
        parts = OrderedDict()
        for one in ids:
            if one != start:
                piece = re.match(r"[-/:.]?[^-/:.]*", one[len(start):]).group(0)
                parts.setdefault(start + piece, []).append(one)
        for longer, group in parts.items():
            walk(longer, group, inherited)

    if any(way != default for way in ways.values()):
        walk("", sorted(ways), default)
    rules = []
    for (api, base), starts in found.items():
        rule = OrderedDict(api=api, models=starts)
        if base:
            rule["base"] = asked(provider["id"], base, [])[0]
        if api == "messages":
            rule["key_header"] = "x-api-key"
        rules.append(rule)
    if rules and dialect != "chat" and default not in found:
        rules.append(OrderedDict(api=dialect, models=[""]))
    for one, way in ways.items():
        start, sent = max(((s, (r["api"], r.get("base"))) for r in rules for s in r["models"] if one.startswith(s)),
                          key=lambda pair: len(pair[0]), default=("", default))
        if sent[0] != way[0]:
            raise Refused("{}: {} would go by {}, and it speaks {}".format(provider["id"], one, sent[0], way[0]))
    return rules


def host_of(url):
    match = re.match(r"^[a-z]+://([^/?#]+)", url)
    return match.group(1).lower() if match else ""


def is_local(url):
    """A server on this machine: its host is a loopback name."""
    return re.sub(r":\d+$", "", host_of(url)) in LOCAL_HOSTS


def dialect_of(provider):
    """The dialect by the adapter, else by the base URL's shape; the reason when there is none."""
    adapter = provider.get("npm") or ""
    if adapter in ADAPTERS:
        return ADAPTERS[adapter], "adapter"
    url = address(provider)
    path = re.sub(r"\{[^}]*\}", "x", url).split("://", 1)[-1]
    path = path[path.index("/"):] if "/" in path else ""
    if path and OPENAI_SHAPE.search(path):
        return "chat", "base URL shape"
    return None, "adapter `{}` and base URL `{}` say no dialect; add a row to {}".format(
        adapter or "none", url or "none", OVERRIDES.name)


# ---------------------------------------------------------------------------------------
# Rules every row keeps.


def refuse(problems):
    if problems:
        raise Refused("\n".join(problems))


def check_row(row):
    """Everything a row needs before it is written; returns what is missing."""
    bad = []
    if not ID.match(row.get("id", "")):
        bad.append("{}: an id is lowercase letters, digits, dots, dashes and underscores".format(row.get("id")))
    if not row.get("name"):
        bad.append("{}: no name".format(row.get("id")))
    if row.get("dialect") not in DIALECTS:
        bad.append("{}: dialect {} is none of {}".format(row.get("id"), row.get("dialect"), ", ".join(DIALECTS)))
    how = row.get("how") or []
    if not how:
        bad.append("{}: no way in".format(row.get("id")))
    for way in how:
        if way not in WAYS:
            bad.append("{}: way in `{}` is none of {}".format(row.get("id"), way, ", ".join(WAYS)))
    for need, field in (("command", "command"), ("exchange", "token"), ("device", "device"), ("browser", "browser")):
        if need in how and not row.get(field):
            bad.append("{}: way in `{}` needs `{}`".format(row.get("id"), need, field))
    if "env" in how and not row.get("env"):
        bad.append("{}: way in `env` needs `env`".format(row.get("id")))
    for name in row.get("env") or []:
        if not ENV_NAME.match(name):
            bad.append("{}: environment variable `{}` is not upper-case".format(row.get("id"), name))
    for name, field in (row.get("fill") or {}).items():
        if not ENV_NAME.match(name):
            bad.append("{}: `fill` names environment variable `{}`, which is not upper-case".format(row.get("id"), name))
        if not PLACEHOLDER.fullmatch("{" + field + "}"):
            bad.append("{}: `fill` maps {}} to `{}`, which is not a placeholder".format(row.get("id"), name, field))
    base = row.get("base") or ""
    if not re.match(r"^(https?://|[a-z]+://|\{[a-z][a-z0-9_]*\}/)", base):
        bad.append("{}: base URL `{}` is not an absolute URL".format(row.get("id"), base))
    if "sigv4" in how and not is_local(base):
        host = host_of(re.sub(r"\{[^}]*\}", "x", base))
        if not (host.endswith(".amazonaws.com") or host.endswith(".api.aws")):
            bad.append("{}: SigV4 on `{}`, which is not an AWS host".format(row.get("id"), host))
    token = row.get("token") or {}
    if "exchange" in how and token.get("style") not in TOKEN_STYLES:
        bad.append("{}: token style `{}` is none of {}".format(row.get("id"), token.get("style"), ", ".join(TOKEN_STYLES)))
    for field in ("url", "field"):
        if "exchange" in how and not token.get(field):
            bad.append("{}: `token` needs `{}`".format(row.get("id"), field))
    if row.get("dialect") == "listed" and not row.get("listed"):
        bad.append("{}: dialect `listed` needs `listed` rules".format(row.get("id")))
    for rule in row.get("listed") or []:
        if rule.get("api") not in ("messages", "chat", "responses"):
            bad.append("{}: a listed rule's api `{}` is none of messages, chat, responses".format(row.get("id"), rule.get("api")))
        if not rule.get("models"):
            bad.append("{}: a listed rule names no model prefixes".format(row.get("id")))
    unknown = sorted(set(row) - set(ROW_FIELDS))
    if unknown:
        bad.append("{}: fields the table does not read: {}".format(row.get("id"), ", ".join(unknown)))
    return bad


def merge(source, override):
    """The source's provider with the override over it; `false` in the override removes a field."""
    row = OrderedDict(id=source["id"])
    row["name"] = text(source.get("name")) or source["id"]
    env = [e for e in (source.get("env") or []) if isinstance(e, str)]
    row["base"], row["fill"], row["env"] = asked(source["id"], address(source), env)
    row["dialect"], _ = dialect_of(source)
    row["how"] = ["key", "env"] if row["env"] else []
    if not override:
        rules = rules_of(source, row["dialect"])
        if len(rules) == 1 and rules[0]["models"] == [""] and "base" not in rules[0]:
            row["dialect"], rules = rules[0]["api"], []
        if rules:
            row["dialect"], row["listed"] = "listed", rules
            row["claude"] = any(r["api"] == "messages" and any("claude" in m for m in r["models"]) for r in rules)
        elif row["dialect"] == "messages":
            row["key_header"] = "x-api-key"
    elif "base" in override:
        row["fill"] = {}
    for field, value in override.items():
        if value is False:
            row.pop(field, None)
        else:
            row[field] = value
    # No variable, no `env` way in.
    if not row.get("env"):
        row["how"] = [way for way in row["how"] if way != "env"]
    return row


def make_table(source, overrides, fetched, origin=SOURCE_URL):
    """The table and the report: rows in the source's order, the overridden ones among them.

    A provider of the source is written when an override names it, or when it is neither built in
    nor local and its dialect and its way in are both known. An override whose provider the source
    does not have is written on its own.
    """
    hand = overrides.get("rows", {})
    wanted = {provider_id: key for key in hand for provider_id in key.split("|")}
    rows, skipped = OrderedDict(), []
    for provider_id, provider in source.items():
        override = hand.get(wanted.get(provider_id, ""), {})
        if provider_id in BUILT_IN and not override:
            skipped.append((provider_id, "a built-in driver serves it, so an account has one path"))
            continue
        if provider_id in SAME:
            skipped.append((provider_id, "the row of {} serves it".format(SAME[provider_id])))
            continue
        if not isinstance(provider, dict):
            skipped.append((provider_id, "not an object in the source"))
            continue
        if not override:
            if is_local(address(provider)):
                skipped.append((provider_id, "a server of your own: the local driver"))
                continue
            if not address(provider):
                skipped.append((provider_id, "neither the source nor ADDRESSES has its address"))
                continue
            dialect, why = dialect_of(provider)
            if not dialect:
                skipped.append((provider_id, why))
                continue
            if not provider.get("env"):
                skipped.append((provider_id, "the source names no environment variable for a key; add a row to " + OVERRIDES.name))
                continue
        row = rows[provider_id] = merge(provider, override)
        if provider_id in RENAMED:
            row["id"], row["name"] = RENAMED[provider_id]
            row["catalogue"] = provider_id
    for key, override in hand.items():
        provider_ids = key.split("|")
        if any(provider_id in rows for provider_id in provider_ids):
            continue
        row = merge({"id": provider_ids[0]}, override)
        if not row["dialect"] or not row["base"]:
            skipped.append((provider_ids[0], "the source has no such provider, and the override gives no "
                          + ("dialect" if not row["dialect"] else "base URL") + "; complete it in " + OVERRIDES.name))
            continue
        rows[provider_ids[0]] = row
    problems = []
    for row in rows.values():
        problems.extend(check_row(row))
    refuse(problems)
    for provider_id in rows:
        if provider_id not in source:
            skipped.append((provider_id, "by hand: the source has no such provider today"))
    return {
        "version": 1,
        "source": origin,
        "fetched": fetched,
        "rows": [clean(row) for row in rows.values()],
    }, skipped


def clean(row):
    """The row as written: what is empty or false is left out."""
    out = OrderedDict()
    for field in ROW_FIELDS:
        value = row.get(field)
        if field != "note" and value not in (None, "", [], {}) and value is not False:
            out[field] = value
    return out


# ---------------------------------------------------------------------------------------
# Writing and the report.


def dump(table):
    """One row a line, so a change reads in review as one changed line."""
    head = json.dumps({k: table[k] for k in ("version", "source", "fetched")}, ensure_ascii=False)
    lines = [head[:-1] + ',"rows":[']
    rows = [json.dumps(row, ensure_ascii=False, separators=(",", ":")) for row in table["rows"]]
    lines.append(",\n".join(rows))
    lines.append("]}")
    return "\n".join(lines) + "\n"


def report(table, skipped, size, overridden_keys=()):
    rows = table["rows"]
    overridden = [r["id"] for r in rows if r["id"] in {p for k in overridden_keys for p in k.split("|")}]
    by_dialect = Counter(r["dialect"] for r in rows)
    by_way = Counter(way for r in rows for way in r["how"])
    overridden = [r["id"] for r in rows if r["id"] in {p for k in overridden_keys for p in k.split("|")}]
    print("providers.json: {} rows, {} bytes, source {} fetched {}".format(len(rows), size, table["source"], table["fetched"]))
    print("by dialect: " + ", ".join("{} {}".format(d, by_dialect[d]) for d in DIALECTS))
    print("by way in: " + ", ".join("{} {}".format(w, by_way[w]) for w in WAYS))
    print("with an override ({}): {}".format(len(overridden), ", ".join(overridden) or "none"))
    print("no row ({}):".format(len(skipped)))
    for provider_id, reason in sorted(skipped):
        print("  {}: {}".format(provider_id, reason))


# ---------------------------------------------------------------------------------------
# The rules, on a made-up source.


def self_test():
    today = "2026-01-01"
    source = {
        "anthropic": {"id": "anthropic", "name": "Anthropic", "env": ["ANTHROPIC_API_KEY"], "npm": "@ai-sdk/anthropic", "api": "https://api.anthropic.com/v1"},
        "groq": {"id": "groq", "name": "Groq", "env": ["GROQ_API_KEY"], "npm": "@ai-sdk/groq", "api": "https://api.groq.com/openai/v1"},
        "lmstudio": {"id": "lmstudio", "name": "LM Studio", "env": ["LM_KEY"], "npm": "@ai-sdk/openai-compatible", "api": "http://localhost:1234/v1"},
        "odd": {"id": "odd", "name": {"en": "Odd"}, "env": ["ODD_KEY"], "npm": "@some/adapter", "api": "https://$REGION.api.odd.test/v1"},
        "mistral": {"id": "mistral", "name": "Mistral", "env": ["MISTRAL_API_KEY"], "npm": "@ai-sdk/mistral"},
        "minimax": {"id": "minimax", "name": "MiniMax", "env": ["M_KEY"], "npm": "@ai-sdk/anthropic", "api": "https://m.test/v1"},
        "gate-way": {"id": "gate-way", "name": "Gateway", "env": ["GATE_WAY_PLACE", "GATE_WAY_KEY"],
                     "npm": "@ai-sdk/openai-compatible", "api": "https://${GATE_WAY_PLACE}.gate.test/v1", "models": {
            "claude-a-1": {"provider": {"npm": "@ai-sdk/anthropic", "api": "https://${GATE_WAY_PLACE}.gate.test/a/v1"}},
            "claude-b-2": {"provider": {"npm": "@ai-sdk/anthropic", "api": "https://${GATE_WAY_PLACE}.gate.test/a/v1"}},
            "gpt-5": {"provider": {"npm": "@ai-sdk/openai"}},
            "gpt-5-open": {}, "gpt-5-pro": {"provider": {"shape": "responses"}},
            "far": {"provider": {"npm": "@ai-sdk/anthropic", "api": "https://elsewhere.test/v1"}},
            "gpt-draw": {"provider": {"npm": "@ai-sdk/anthropic"}, "tool_call": False},
            "glm": {}}},
        "all-one": {"id": "all-one", "name": "One", "env": ["ONE_KEY"], "npm": "@ai-sdk/openai-compatible", "api": "https://one.test/v1",
                    "models": {"a": {"provider": {"shape": "responses"}}, "b": {"provider": {"shape": "responses"}}}},
        "zai": {"id": "zai", "name": "Z", "env": ["Z_KEY"], "npm": "@ai-sdk/openai-compatible", "api": "https://z.test/v1"},
        "nowhere": {"id": "nowhere", "name": "Nowhere", "env": [], "npm": None, "api": None},
        "hand": {"id": "hand", "name": "Hand", "env": [], "npm": "@x/y", "api": "https://api.hand.test/ml/v1"},
    }
    overrides = {"rows": {
        "hand": {"dialect": "chat", "how": ["key"], "note": "a made-up row"},
        "unheard": {"name": "Unheard", "base": "https://api.unheard.test/v1", "dialect": "chat", "how": ["key"]},
        "half": {"name": "Half", "how": ["key"]},
        "digit": {"name": "Digit", "base": "https://api.digit.test/v1", "dialect": "chat", "how": ["key", "env"], "env": ["302AI_API_KEY"]},
    }}
    table, skipped = make_table(source, overrides, today)
    ids = [r["id"] for r in table["rows"]]
    assert ids == ["groq", "odd", "mistral", "minimax", "gate-way", "all-one", "zai-api", "hand", "unheard", "digit"], ids
    assert table["rows"][0]["base"] == "https://api.groq.com/openai/v1"
    assert table["rows"][1]["name"] == "Odd" and table["rows"][1]["base"] == "https://{region}.api.odd.test/v1"
    row = {r["id"]: r for r in table["rows"]}
    assert row["mistral"]["base"] == "https://api.mistral.ai/v1", row["mistral"]
    assert (row["minimax"]["dialect"], row["minimax"]["key_header"]) == ("messages", "x-api-key")
    assert row["zai-api"]["catalogue"] == "zai", "a built-in driver has the name"
    assert row["all-one"]["dialect"] == "responses" and "listed" not in row["all-one"], row["all-one"]
    gate = row["gate-way"]
    assert (gate["base"], gate["fill"], gate["env"]) == ("https://{place}.gate.test/v1", {"GATE_WAY_PLACE": "place"}, ["GATE_WAY_KEY"])
    assert "models" not in gate and gate["claude"] and gate["dialect"] == "listed", gate
    assert gate["listed"] == [
        {"api": "messages", "models": ["claude"], "base": "https://{place}.gate.test/a/v1", "key_header": "x-api-key"},
        {"api": "responses", "models": ["gpt-5"]},
        {"api": "chat", "models": ["gpt-5-open"]},
    ], gate["listed"]
    reasons = dict(skipped)
    assert "anthropic" in reasons and "lmstudio" in reasons and "nowhere" in reasons, reasons
    assert "half" in reasons and "complete it" in reasons["half"], reasons
    # A planted row with no dialect, no way in, or an unknown field is refused.
    for planted in ({"dialect": "listed"}, {"how": []}, {"how": ["command"]}, {"how": ["sigv4"]},
                    {"bogus": 1}, {"how": ["exchange"], "token": {"url": "https://t.test", "style": "nope", "field": "t"}}):
        bad = {"rows": {"groq": planted}}
        try:
            make_table(source, bad, today)
        except Refused as refused:
            assert "groq" in str(refused), (planted, str(refused))
        else:
            raise AssertionError("a planted row was written: {}".format(planted))
    # An override's `false` removes a field.
    table, _ = make_table(source, {"rows": {"groq": {"env": False}}}, today)
    assert table["rows"][0]["how"] == ["key"], table["rows"][0]
    # The dump is one row a line and reads back whole.
    written = dump(table)
    assert written.count("\n") == len(table["rows"]) + 2, written
    assert json.loads(written)["rows"][0]["id"] == "groq"
    print("self-test: ok")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--source", type=Path, help="a saved api.json instead of the network")
    parser.add_argument("--origin", help="what the table's header says of its source")
    parser.add_argument("--check", action="store_true", help="exit 1 when the committed table differs (needs --source: never the network)")
    parser.add_argument("--out", type=Path, help="write here instead of rust/assets/providers.json")
    parser.add_argument("--self-test", action="store_true", help="run the rules on a made-up source")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return 0
    origin = SOURCE_URL
    if args.check and not args.source:
        print("--check reads no network: give --source FILE", file=sys.stderr)
        return 2
    if args.source:
        raw, fetched = args.source.read_text(encoding="utf-8"), datetime.date.today().isoformat()
        origin = "{} as saved in {}".format(SOURCE_URL, args.source.name)
    else:
        try:
            raw = fetch(SOURCE_URL)
        except (OSError, urllib.error.URLError, ValueError) as error:
            print("models.dev could not be read ({}); the committed table is kept".format(error), file=sys.stderr)
            return 2
        fetched = datetime.date.today().isoformat()
    try:
        source = json.loads(raw)
    except ValueError as error:
        print("the models.dev file is cut short or not JSON ({}); the committed table is kept".format(error), file=sys.stderr)
        return 2
    try:
        overrides = json.loads(OVERRIDES.read_text(encoding="utf-8"))
        table, skipped = make_table(source, overrides, fetched, args.origin or origin)
    except Refused as refused:
        print("refused:\n" + str(refused), file=sys.stderr)
        return 1
    written = dump(table)
    report(table, skipped, len(written.encode("utf-8")), overrides.get("rows", {}))
    if args.check:
        # The rows, never the fetch date: the table changes when the source or an override does.
        held = json.loads(TABLE.read_text(encoding="utf-8"))["rows"] if TABLE.exists() else None
        if held != table["rows"]:
            print("{} is not what the source and the overrides give; run {}".format(TABLE, Path(__file__).name), file=sys.stderr)
            return 1
        return 0
    out = args.out or TABLE
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(written, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
