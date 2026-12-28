"""cdeck's own harness as an agent of Harbor (`harbor run --agent-import-path agents:Native`), behind a cdeck router of its
own in the task's container, which counts the tokens. The programs come in by one read-only mount (BENCH, made by
bench.sh); a container needs no network and holds no login. The model is named exactly: published runs name it so."""

import json
import os
import shlex
import sys
import tempfile
import time
from pathlib import Path

from harbor.agents.installed.base import BaseInstalledAgent
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import audit  # noqa: E402
import harness  # noqa: E402

BENCH = "/opt/cdeck-bench"
STATE = "/opt/cdeck-state"
LOGS = "/logs/agent"
TIERS = {"fable": "T1", "opus": "T2", "sonnet": "T3", "haiku": "T4"}
HOUR = 3_600_000


def family(model: str) -> str:
    return next(word for word in TIERS if word in model)


def only(models: dict, exact: list[str]) -> dict:
    """The catalogue with each of `exact` as the one member of its family, so that the family's tier can mean nothing else."""
    rows = models["models"]
    for model in exact:
        rows = [row for row in rows if family(model) not in row["id"] or row["id"] == model]
        if not any(row["id"] == model for row in rows):
            raise SystemExit(f"{model} is not in the catalogue that SWE_MODELS names")
    return {**models, "models": rows}


def made_up(into: Path, exact: list[str]) -> None:
    """The folders of a machine that is signed in to one Claude plan, with a login that opens nothing."""
    now = int(time.time() * 1000)
    for name in ("cdeck", "claude", "person", "home"):
        (into / name).mkdir()
    login = {
        "accessToken": "made-up-access",
        "refreshToken": "made-up-refresh",
        "expiresAt": now + 20 * HOUR,
        "refreshTokenExpiresAt": now + 500 * HOUR,
        "scopes": ["user:inference", "user:profile"],
        "subscriptionType": "max",
        "rateLimitTier": "default_claude_max_20x",
    }
    profile = {
        "name": "plan",
        "provider": "anthropic",
        "createdAt": "2026-12-19T11:22:58.147Z",
        "login": {"dir": f"{STATE}/claude"},
    }
    window = {"pct": 1, "resetsAt": now + 90 * HOUR}
    account = {"state": "ok", "fetchedAt": now, "fiveHour": window, "weekly": window}
    usage = {
        "version": 2,
        "backoffUntil": now + 19 * HOUR,
        "buckets": {},
        "claims": {},
        "accounts": {"slot:plan": account},
    }
    files = {
        "claude/.credentials.json": {"claudeAiOauth": login},
        "cdeck/profiles.json": {"version": 2, "profiles": {"plan": profile}},
        "cdeck/usage.json": usage,
    }
    # What a signed-in machine knows of the models: names and windows.
    known = Path(os.environ["SWE_MODELS"])
    kept = json.loads(known.read_text())
    models = {**only(kept["providers"]["anthropic"], exact), "fetchedAt": now}
    files["cdeck/models.json"] = {"version": kept.get("version", 1), "providers": {"anthropic": models}}
    for name, value in files.items():
        (into / name).write_text(json.dumps(value))
    (into / "claude/.credentials.json").chmod(0o600)
    (into / "cdeck/settings").write_text("CDECK_LISTEN=local\n")


class Native(BaseInstalledAgent):
    def __init__(
        self, *args, effort: str = "high", writer: str | None = None, writer_effort: str | None = None, **more
    ):
        self._effort = effort
        # The exact weaker model that writes, where it is another, and how hard is thought meanwhile.
        self._writer = writer
        self._writer_effort = writer_effort
        super().__init__(*args, **more)

    @staticmethod
    def name() -> str:
        return "cdeck-native"

    @property
    def model(self) -> str:
        return (self.model_name or "").split("/")[-1]

    @property
    def _exact(self) -> list[str]:
        return [model for model in (self.model, self._writer) if model]

    def _told(self) -> str:
        settings = {"effort": self._effort, "writer-effort": self._writer_effort}
        settings["writer"] = self._writer and TIERS[family(self._writer)]
        return " ".join(f"--{name} {value}" for name, value in settings.items() if value)

    def get_version_command(self) -> str | None:
        return f"{BENCH}/bin/cdeck --version"

    async def install(self, environment: BaseEnvironment) -> None:
        with tempfile.TemporaryDirectory(prefix="swe-") as temp:
            made_up(Path(temp), self._exact)
            await self.exec_as_root(environment, f"mkdir -p {STATE}")
            await environment.upload_dir(Path(temp), STATE)

    def command(self, prompt: str) -> str:
        tier = TIERS[family(self.model)]
        return f"cdeck run --json --on native --profile plan --tier {tier} {self._told()} --mode bypass -- {prompt}"

    async def run(self, instruction: str, environment: BaseEnvironment, context: AgentContext) -> None:
        run = self.command(shlex.quote(self.render_instruction(instruction)))
        enter = f"BENCH={BENCH} STATE={STATE} MODELS={shlex.quote(" ".join(self._exact))} bash {BENCH}/enter.sh {run} > {LOGS}/out.jsonl 2> {LOGS}/err.txt < /dev/null"
        try:
            await self.exec_as_agent(environment, enter)
        finally:
            keep = (
                f"cp -r {STATE}/cdeck/router/ledger {LOGS}/ledger; cp -r {STATE}/person/projects {LOGS}/projects; "
                f"cp -r {STATE}/cdeck/sessions {LOGS}/sessions; cp {STATE}/*.log {LOGS}/; chmod -R a+rX {LOGS}; true"
            )
            await self.exec_as_agent(environment, keep)

    def populate_context_post_run(self, context: AgentContext) -> None:
        ledger = self.logs_dir / "ledger"
        if not ledger.is_dir():
            return
        found = harness.ledger_totals(ledger, audit.weigh) or {}
        context.n_cache_tokens = found.get("cache_read")
        context.n_output_tokens = found.get("output")
        context.n_input_tokens = sum(found.get(name) or 0 for name in ("input", "cache_read", "cache_creation"))
        context.metadata = found
