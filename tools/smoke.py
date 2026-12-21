"""Exercise a downloaded FORGE executable on its target OS in a disposable repo."""
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path


def responses(data):
    """The caller handles the requests after FORGE has exited."""
    assert data["protocol"] == 1
    replies = []
    for packet in reversed(data["requests"]):
        answer = {"request_id": packet["request_id"]}
        if packet["request"] == "implement":
            path = Path(packet["worktree"]) / packet["owns"][0]
            path.write_text("usage\n")
            answer["result"] = "implemented"
        else:
            assert packet["request"] == "review"
            assert packet["checks"]["docs"]["outcome"] == "pass"
            answer.update(result="reviewed", by="peer", decision="approve", note="Usage present")
        replies.append(answer)
    return json.dumps(replies)


def smoke(binary, guide):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        env = dict(os.environ, HOME=str(root), USERPROFILE=str(root), XDG_CONFIG_HOME=str(root / "config"),
                   GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                   GIT_AUTHOR_NAME="Fixture", GIT_COMMITTER_NAME="Fixture",
                   GIT_AUTHOR_EMAIL="test@example.invalid", GIT_COMMITTER_EMAIL="test@example.invalid")
        repo = root / "git project"
        repo.mkdir()

        def run(*cmd, stdin=None):
            result = subprocess.run(cmd, cwd=repo, env=env, input=stdin, capture_output=True, text=True, encoding="utf-8")
            if result.returncode:
                raise RuntimeError(f"{cmd}: {result.stdout} {result.stderr}")
            return result.stdout.strip()

        def forge(*args, stdin=None):
            return json.loads(run(binary, "--json", *args, stdin=stdin))

        version = run(binary, "--version")
        if guide:
            result = forge("update", "check", "--guide", guide, "--candidate", binary)
            assert result["status"] == "current" and result["candidate_verified"]
            assert result["installed_sha256"] == result["candidate_sha256"]
            assert version == "forge " + result["version"]
            assert "Source revision: " + result["revision"] in run(binary, "--help")
        run("git", "init", "-q", "-b", "forge/sample/session")
        run("git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
            "commit", "-q", "--allow-empty", "-m", "base")
        assert forge("doctor")["ok"]
        assert forge("next")["phase"] == "no_plan"
        code = "```python\nimport os\nassert os.environ['REV'] == os.environ['FORGE_REVISION']\n```\n```text\nskip\n```\n"
        create = ("artifact", "add", "sample", "checks", "--file", "-")
        assert not forge(*create, stdin=code)["applied"]
        added = forge(*create, "--apply", stdin=code)
        assert forge("artifact", "show", "sample", "checks.md")["digest"] == added["next_digest"]
        run("git", "add", "-f", ".forge/sessions/sample/checks.md")
        run("git", "commit", "-qm", "example checks")
        inspection = forge("checks", "sample")
        assert [b["selected"] for b in inspection["blocks"]] == [True, False]
        if os.name != "nt":
            checked = forge("checks", "sample", "--apply", "--digest", inspection["digest"])
            assert checked["outcome"] == "pass" and checked["runs"][0]["blocks"] == [1]
        forge("artifact", "remove", "sample", "checks", "--digest", added["next_digest"], "--apply")
        run("git", "commit", "-qam", "retire example checks")
        forge("init", "sample")
        assert forge("validate", "sample")["phase"] == "draft"
        edit = ("task", "update", "sample", "T1", "--title", "Release smoke test")
        proposed = forge(*edit)
        forge(*edit, "--apply", "--digest", proposed["digest"])
        assert forge("task", "show", "sample", "T1")["digest"] == proposed["next_digest"]
        forge("plan", "sample")
        forge("approve", "sample", "--digest", proposed["next_digest"], "--by", "operator")
        run("git", "add", ".forge")
        run("git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
            "commit", "-q", "-m", "approve")
        assert forge("next", "--recursive")["parallel"] == ["sample/T1"]
        preview = forge("task", "split", "sample", "T1", "--into", "child")
        assert not Path(preview["path"]).exists()
        assert forge("tree")["totals"]["leaves"] == 1
        sink = root / "tickets.json"
        config = root / "execute.toml"
        peer = [sys.executable, str(Path(__file__).resolve()), "--fixture"]
        config.write_text(
            "tickets = " + json.dumps(peer + ["tickets", str(sink)]) + "\n"
            "[checks]\ndocs = ['git','grep','-q','usage','--','README.md','EXAMPLE']\n")
        run_args = ("execute", "driver", "--by", "worker", "--config", str(config),
                    "--recursive", "--parallel", "2")
        planned = forge("session", "add", "driver")
        dispatcher = Path(planned["dispatcher"])
        assert not dispatcher.exists() and not sink.exists()
        assert forge(*run_args, "--apply")["status"] == "blocked"
        assert not dispatcher.exists()
        created = forge("session", "add", "driver", "--apply")
        assert created["dispatcher"] == str(dispatcher) and dispatcher != repo
        plan = 'version = 1\ntitle = "CLI"\n'
        for task, path in (("T1", "README.md"), ("T2", "EXAMPLE")):
            plan += (f'[[task]]\nid="{task}"\ntitle="Usage"\nkind="docs"\n'
                     f'owns=["{path}"]\ndepends=[]\nverify=["docs"]\nissues=["CLI-1"]\n')
        (dispatcher / created["path"]).write_text(plan, encoding="utf-8")
        digest = forge("-C", dispatcher, "validate", "driver")["digest"]
        forge("-C", dispatcher, "plan", "driver")
        run("git", "-C", dispatcher, "add", "-f", ".forge/sessions/driver")
        run("git", "-C", dispatcher, "commit", "-qm", "publish plan")
        assert forge(*run_args, "--apply")["status"] == "blocked" and not sink.exists()
        forge("-C", dispatcher, "approve", "driver", "--by", "operator", "--digest", digest)
        run("git", "-C", dispatcher, "add", "-f", ".forge/sessions/driver")
        run("git", "-C", dispatcher, "commit", "-qm", "approve plan")
        assert forge(*run_args)["next"]["tasks"] == ["T1", "T2"] and not sink.exists()
        waiting = forge(*run_args, "--apply")
        assert len(waiting["requests"]) == 2 and waiting["tickets_synced"]
        assert json.loads(sink.read_text())["desired"] == {"CLI-1": "in_progress"}
        review = forge(*run_args, "--apply", "--reply", "-", stdin=responses(waiting))
        assert [s["task"] for s in review["steps"] if s["action"] == "implement"] == ["T1", "T2"]
        done = forge(*run_args, "--apply", "--reply", "-", stdin=responses(review))
        assert done["status"] == "done"
        assert [s["task"] for s in done["steps"] if s["action"] == "review"] == ["T1", "T2"]
        assert json.loads(sink.read_text())["desired"] == {"CLI-1": "done"}
        assert run("git", "status", "--porcelain") == ""
        assert not (repo / "README.md").exists()
        args = ("install", "--all", "--tickets", "--global")
        preview = forge(*args, "--dry-run")["adapters"]
        assert len(preview) == 106 and all(not Path(row["path"]).exists() for row in preview)
        forge(*args)
        assert all(row["state"] == "current" for row in forge(*args, "--check")["adapters"])
        for name, usage in (("context", "forge context SESSION --task TASK --json"),
                            ("artifact", "forge artifact show SESSION NAME --json"),
                            ("checks", "forge checks SESSION --json")):
            entries = [row for row in preview if any(part.startswith(f"forge-{name}") for part in Path(row["path"]).parts[-2:])]
            assert {row["harness"] for row in entries} == {"opencode", "claude", "codex", "cursor", "gemini", "antigravity", "copilot", "kiro"}
            for row in entries:
                assert usage in Path(row["path"]).read_text()
        command = root / "config/opencode/commands/forge-execute.md"
        command.write_text("Old prompt with custom dispatcher\n")
        packet = forge(*args, "--dry-run")["migration"]
        assert packet["request"] == "migrate_adapters"
        if guide:
            assert packet["revision"] == result["revision"]
        answer = json.dumps({"request_id": packet["request_id"], "files": [
            {"path": str(command), "result": "merge", "frontmatter": "agent: dispatcher",
             "instructions": "Preserve the local review gate."}]})
        plan = forge(*args, "--reply", "-", "--dry-run", stdin=answer)
        assert command.read_text().startswith("Old prompt")
        assert forge(*args, "--reply", "-", stdin=answer)["changes"] == plan["changes"]
        assert "agent: dispatcher" in command.read_text() and "forge execute SESSION" in command.read_text()
        assert forge(*args, "--check")["status"] == "ready"
        print(f"{binary.name}: {version}, Git, draft edit, recursive preview, caller-driven batches + tickets, 8 harnesses + migration OK"
              + (", release hashes OK" if guide else ""))


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1:3] == ["--fixture", "tickets"]:
        data = json.load(sys.stdin)
        assert data["protocol"] == 1
        Path(sys.argv[3]).write_text(json.dumps(data))
        sys.exit(0)
    if len(sys.argv) not in (2, 3) or not __debug__:
        sys.exit("Run python3 tools/smoke.py <executable> [update.txt] without -O")
    smoke(Path(sys.argv[1]).resolve(strict=True),
          Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) == 3 else None)
