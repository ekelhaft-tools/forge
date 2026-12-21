"""Rehearse a project upgrade with trusted old and new release binaries."""
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path


def rehearse(old, new, guide):
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp).resolve()
        repo = home / "independent project"
        repo.mkdir()
        env = dict(os.environ, HOME=str(home), USERPROFILE=str(home),
                   XDG_CONFIG_HOME=str(home / "config"), GIT_CONFIG_GLOBAL=os.devnull,
                   GIT_CONFIG_NOSYSTEM="1")
        env.pop("FORGE_BIN", None)

        def call(binary, *args, reply=None):
            output = subprocess.run([binary, *args, "--json"], cwd=repo, env=env,
                                    input=reply, capture_output=True, encoding="utf-8")
            if output.returncode:
                raise RuntimeError(f"{args}: {output.stdout} {output.stderr}")
            return json.loads(output.stdout)

        upgrade = call(old, "update", "check", "--guide", guide, "--candidate", new)
        assert upgrade["status"] == "update_available" and upgrade["candidate_verified"]
        subprocess.run(["git", "init", "-q"], cwd=repo, env=env, check=True)
        harnesses = ["opencode", "claude", "codex", "copilot"]
        call(old, "install", *harnesses)
        context = repo / ".opencode/commands/forge-context.md"
        rule = "Always cite the release checklist before handoff."
        header = "agent: team-audit\ntools:\n  edit: false"
        original = context.read_text(encoding="utf-8")
        context.write_text(original.replace("\n---\n", f"\n{header}\n---\n", 1) + rule + "\n",
                           encoding="utf-8")
        extension = context.with_name("forge-team.md")
        extension.write_text("Local release notes", encoding="utf-8")
        prompt = repo / ".github/prompts/forge-execute.prompt.md"
        skill = repo / ".github/skills/forge-execute/SKILL.md"
        if prompt.exists():
            with prompt.open("a", encoding="utf-8") as file:
                file.write(rule + "\n")

        def snapshot():
            return {p: p.read_bytes() for p in repo.rglob("*")
                    if ".git" not in p.parts and p.is_file()}

        before = snapshot()
        preview = call(new, "install", "--dry-run")
        request = preview["migration"]
        assert request["revision"] == upgrade["revision"]
        assert request["args"] == ["install", *harnesses]
        assert request["request"] == "migrate_adapters"
        choices = []
        for item in preview["adapters"]:
            if item["state"] != "conflict":
                continue
            choice = {"path": item["path"], "result": "template"}
            if Path(item["path"]) == context:
                choice.update(result="merge", preserve_metadata=True, instructions=rule)
            if Path(item["path"]) == skill and prompt in before:
                assert Path(item["legacy_prompt"]["path"]) == prompt
                choice.update(result="merge", instructions=rule)
            choices.append(choice)
        reply = json.dumps({"request_id": request["request_id"], "files": choices})
        planned = call(new, *request["args"], "--reply", "-", "--dry-run", reply=reply)
        assert before == snapshot()
        applied = call(new, "install", "--reply", "-", reply=reply)
        assert applied["changes"] == planned["changes"]
        after = snapshot()
        check = call(new, "install", "--check")
        assert check["status"] == "ready" and check["migration"] is None
        assert {a["harness"] for a in check["adapters"]} == set(harnesses)
        assert len(check["adapters"]) == 50
        assert {Path(a["path"]) for a in check["adapters"]} == after.keys() - {extension}
        assert after[extension] == before[extension]
        assert not list((repo / ".github/prompts").glob("forge-*.prompt.md"))
        assert len(list((repo / ".github/skills").glob("forge-*/SKILL.md"))) == 12
        execute = skill.read_text(encoding="utf-8")
        assert execute.startswith("---\nname: forge-execute\n") and "agent: agent" not in execute
        if prompt in before:
            assert execute.count(rule) == 1
        merged = context.read_text(encoding="utf-8")
        assert header in merged and merged.count(rule) == 1
        assert "forge context SESSION --task TASK --json" in merged
        assert call(new, "install")["adapters"] == check["adapters"] and after == snapshot()
        print(f'{upgrade["installed"]} -> {upgrade["version"]}: {len(choices)} migrations, '
              '50 adapters, Copilot skills, custom metadata, local rules, extension and repeat install OK')


if __name__ == "__main__":
    if len(sys.argv) < 4 or not __debug__:
        sys.exit("Run python3 tools/check-upgrade.py NEW_BINARY UPDATE_TXT OLD_BINARY... without -O")
    candidate, guide, *previous = [Path(p).resolve(strict=True) for p in sys.argv[1:]]
    for binary in previous:
        rehearse(binary, candidate, guide)
