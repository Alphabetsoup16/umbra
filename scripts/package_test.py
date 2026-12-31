"""Exercise the extracted product with an empty home, no agent and no user PATH."""
import json
import os
from pathlib import Path
import shutil
import sqlite3
import pty
import select
import time
import subprocess
import tempfile


def check(binary, root):
    if not __debug__:
        raise RuntimeError("Package tests require assertions")
    with tempfile.TemporaryDirectory(prefix="Umbra's test ", dir=root) as temp:
        home = Path(temp).resolve()
        native = home / ".local/lib/umbra/umbra-native"
        native.parent.mkdir(parents=True)
        shutil.copy2(binary, native)
        native.chmod(0o700)
        cli = home / ".local/bin/umbra"
        ledger = home / ".local/share/umbra/installation.json"
        config = home / ".codex/hooks.json"
        plugin = home / ".gemini/config/plugins/umbra"
        claude = home / ".claude/settings.json"
        env = dict(HOME=str(home), PATH="/usr/bin:/bin", TMPDIR=temp, GIT_CONFIG_NOSYSTEM="1",
                   UMBRA_LAB="1", UMBRA_PREDICT="test", UMBRA_HOME=str(home / "isolated"))

        def run(*args, code=0):
            p = subprocess.run(args, cwd=home, env=env, capture_output=True, text=True, timeout=12)
            assert p.returncode == code, (args, p.returncode, p.stdout, p.stderr)
            return p.stdout

        def setup(*args, **kw):
            return run(native, "setup", *args, **kw)

        def terminal_setup(*values, account=False, code=0, during=None):
            master, slave = pty.openpty()
            try:
                cmd = [cli, "setup"] + ([] if values else ["--check"])
                with subprocess.Popen(cmd, cwd=home, env=env,
                                      stdin=slave, stdout=slave, stderr=subprocess.PIPE) as proc:
                    try:
                        output = bytearray()
                        sent = 0
                        deadline = time.monotonic()+12
                        while proc.poll() is None:
                            assert time.monotonic()<deadline,output
                            if select.select([master],[],[],0.1)[0]:
                                output.extend(os.read(master,4096))
                                if b"[Enter cancels]" in output:
                                    assert sent < len(values),output
                                    if account and sent == 0:
                                        assert b"Account-wide hooks" in output and b"all listed account-wide" in output
                                    else:
                                        assert b"Enter project numbers" in output
                                    if during:
                                        during()
                                    os.write(master, values[sent]+b"\n")
                                    sent += 1
                                    output.clear()
                        while select.select([master],[],[],0)[0]:
                            output.extend(os.read(master,4096))
                        assert sent == len(values) and proc.returncode==code,output
                        return output.decode()
                    finally:
                        if proc.poll() is None:
                            proc.kill()
            finally:
                os.close(master)
                os.close(slave)

        setup("--managed","--apply",code=1)
        setup("--managed","--remove",code=1)
        assert not ledger.exists()
        # The demo works before setup, even outside Git. No dependencies or files.
        before = set(home.rglob("*"))
        assert "update [--check]" in run(native,"update","--help")
        run(native,"update","--force",code=1)
        run(native,"update","--check","--apply",code=1)
        run(native,"update","--apply","--apply",code=1)
        assert "MATCH" in run(native, "demo")
        assert "MISS" in run(native, "demo", "--edit")
        assert run(native, "demo", "--html") == (Path(__file__).resolve().parents[1]/"docs/demo.html").read_text()
        run(native,"demo","--write",code=2)
        assert set(home.rglob("*")) == before
        run(native, "doctor", "--setup", code=1)
        setup()
        assert not cli.exists() and not ledger.parent.exists()
        setup("--apply")
        empty = run(cli, "doctor", "--setup")
        assert "No client configured" in empty and "No supported hooks selected" in empty
        assert not config.parent.exists() and not plugin.exists()
        run("git", "init", "-q")
        assert "first commit" in run(cli, "predict", "--stats", "--json", code=2)
        run("git", "-c", "user.name=Fixture", "-c", "user.email=f@example.invalid",
            "commit", "--allow-empty", "-qm", "initial")
        assert json.loads(run(cli, "predict", "--stats", "--json"))["mode"] == "shadow"
        assert "Explore now" in run(cli,"status")
        assert "Eligible 0" in run(cli,"predict","--summary")
        assert json.loads(run(cli,"predict","--summary","--json"))["by_host"] == {}
        run(cli,"predict","--off")
        assert not run(cli,"predict","--summary",code=2)
        run(cli,"predict","--shadow")
        config.parent.mkdir()
        plugin.parent.mkdir(parents=True)
        claude.parent.mkdir()
        prior = '{"custom":"Résumé","hooks":{"Stop":[{"command":"echo keep"}]}}\n'
        config.write_text(prior)
        claude.write_text("{")
        original = ledger.read_bytes()
        setup("--apply","--managed", code=1)
        assert config.read_text() == prior and ledger.read_bytes() == original
        claude.unlink()
        claude.symlink_to(config)
        setup("--apply", code=1)
        claude.unlink()
        plugin.symlink_to(config.parent)
        setup("--apply", code=1)
        plugin.unlink()
        terminal_setup(b"", account=True)
        assert config.read_text() == prior and not claude.exists() and ledger.read_bytes() == original
        terminal_setup(b"yes", account=True, code=1)
        assert config.read_text()==prior and ledger.read_bytes()==original
        terminal_setup(b"hooks", account=True)
        state = json.loads(config.read_text())
        assert state["custom"] == "Résumé" and state["hooks"]["Stop"][0]["command"] == "echo keep"
        assert len(state["hooks"]["Stop"]) == 2 and (plugin / "plugin.json").is_file()
        assert claude.exists() and ledger.stat().st_mode & 0o777 == 0o600
        assert "Already current" in setup("--apply")
        run(cli, "doctor", "--setup")
        def mode():
            return json.loads(run(cli,"status","--json"))["mode"]
        assert mode()=="advisory"
        setup("--managed")
        terminal_setup(b"")
        assert mode()=="advisory"
        terminal_setup(b"1")
        assert mode()=="managed"
        assert "learning silently" in run(cli,"status")
        with sqlite3.connect(home/"isolated/live/state.sqlite") as db:
            db.execute("UPDATE config SET trusted='fixture'")
        setup("--apply","--managed")
        assert db.execute("SELECT trusted FROM config").fetchone()==("fixture",)
        db.close()
        run(cli,"mode","off")
        setup("--apply")
        setup("--managed","--apply",code=1)
        assert mode()=="off"
        run(cli,"mode","advisory")
        setup("--managed","--apply")
        assert mode()=="managed"
        # Real client formats, isolated history. A project needs both path and session evidence.
        def project(client, name):
            root = home/name
            run("git", "init", "-q", root)
            run("git", "-C", root, "-c", "user.name=Fixture", "-c", "user.email=f@example.invalid",
                "commit", "--allow-empty", "-qm", "initial")
            (root/"app.js").write_text("export const value = 1;")
            payload = (dict(session_id=name, tool_name="apply_patch",
                            tool_input=dict(patch="*** Begin Patch\n*** Update File: app.js\n@@\n*** End Patch"))
                       if client=="codex" else dict(conversationId=name, stepIdx=1,
                            toolCall=dict(name="edit_file", args=dict(TargetFile=str(root/"app.js")))))
            subprocess.run([cli,"hook",client,"PostToolUse"], cwd=root,env=env,check=True,capture_output=True,
                           input=json.dumps(dict(payload,cwd=str(root))),text=True,timeout=12)
            subprocess.run([cli,"hook",client,"Stop"], cwd=root,env=env,check=True,capture_output=True,
                           input=json.dumps(dict(payload,cwd=str(root))),text=True,timeout=12)
            return root

        def in_repo(root,*args):
            return subprocess.check_output([cli,*args],cwd=root,env=env,text=True,timeout=12)

        def managed(root):
            return json.loads(in_repo(root,"status","--json"))["mode"]=="managed"

        first=project("codex","apricot")
        second=project("antigravity","coconut")
        assert "apricot" not in setup()
        preview=terminal_setup()
        assert 'apricot" · codex' in preview and 'coconut" · antigravity' in preview,preview
        assert "apricot" not in setup("--managed")
        setup("--apply")
        terminal_setup(b"1,99",code=1)
        assert not managed(first) and not managed(second)
        terminal_setup(b"all",code=1,during=lambda: in_repo(second,"mode","off"))
        assert not managed(first) and "coconut" not in terminal_setup()
        in_repo(second,"mode","advisory")
        assert "coconut" not in terminal_setup()
        third=project("antigravity","blueberry")
        terminal_setup(b"1")
        assert managed(third) != managed(first)
        terminal_setup(b"all")
        assert managed(first) and managed(third) and not managed(second)
        assert "apricot" not in terminal_setup()
        stale=project("codex","durian")
        moved=home/"moved"
        terminal_setup(b"all",code=1,during=lambda: stale.rename(moved))
        stale.symlink_to(moved)
        assert "durian" not in terminal_setup() and not managed(moved)
        stale.unlink()
        moved.rename(stale)
        assert "durian" in terminal_setup()
        with sqlite3.connect(home/"isolated/live/state.sqlite") as live:
            live.execute("UPDATE sessions SET seen=0")
        assert "durian" not in terminal_setup()
        # A replacement at the stable location must preserve settings and the original backup.
        replacement = native.with_suffix(".new")
        shutil.copy2(native, replacement)
        os.replace(replacement, native)
        assert "Already current" in setup("--apply")
        installed = config.read_bytes()
        # A restored dotfile is not proof of ownership. Never delete its launcher.
        original = ledger.read_bytes()
        ledger.unlink()
        run(cli, "doctor", "--setup", code=1)
        setup("--remove", "--apply", code=1)
        assert cli.exists() and config.read_bytes() == installed and not ledger.exists()
        ledger.write_bytes(original)
        ledger.chmod(0o600)
        # Changing unrelated preferences is safe. Edited groups remain unresolved.
        settings = json.loads(claude.read_text())
        settings["theme"] = "dark"
        settings["hooks"]["Other"] = [{"command": "echo unrelated"}]
        claude.write_text(json.dumps(settings))
        run(cli, "doctor", "--setup")
        setup("--apply")
        assert json.loads(claude.read_text()) == settings
        setup("--remove", "--apply")
        assert json.loads(claude.read_text()) == {"theme":"dark","hooks":{"Other":[{"command":"echo unrelated"}]}}
        claude.unlink()
        config.write_bytes(installed)
        setup("--apply", code=1)
        assert not cli.exists() and config.read_bytes() == installed
        config.write_text(prior)
        setup("--apply")
        original = ledger.read_bytes()
        config.write_text("{}")
        setup("--remove", "--apply", code=1)
        setup("--apply", code=1)
        run(cli, "doctor", "--setup", code=1)
        assert cli.exists() and config.read_text() == "{}" and not claude.exists() and not (plugin/"plugin.json").exists()
        retained = json.loads(ledger.read_text())
        expected = [r for r in json.loads(original) if r["file"] == str(cli) or Path(r["file"]).is_relative_to(config.parent)]
        assert sorted(retained, key=lambda r:r["file"]) == sorted(expected, key=lambda r:r["file"])
        config.write_bytes(installed)
        setup("--remove")
        assert config.read_bytes() == installed
        setup("--remove", "--apply")
        assert config.read_text() == prior and not cli.exists() and not ledger.exists()
        assert not claude.exists() and not (plugin / "plugin.json").exists()
        assert json.loads(run(native, "predict", "--stats", "--json"))["mode"] == "shadow"
        config.write_bytes(installed)
        state["hooks"]["Stop"][-1]["hooks"].append({"command": "echo shared"})
        config.write_text(json.dumps(state))
        setup("--apply", code=1)
        assert not cli.exists()
        config.write_text(prior)
        cli.write_text("unrelated")
        setup("--apply", code=1)
        assert cli.read_text() == "unrelated"
        cli.unlink()
        # Force a failure on the second write, after the launcher was created.
        run("/bin/sh", "-c", 'touch "$HOME/.codex/.umbra-$$.tmp" && exec "$1" setup --apply',
            "fixture", native, code=1)
        assert not cli.exists() and config.read_text() == prior and not ledger.exists()
        assert len(list(config.parent.glob(".umbra-*.tmp"))) == 1
        setup("--apply")
        run(native, "doctor", "--setup")
        setup("--remove", "--apply")
        assert config.read_text() == prior and not cli.exists()
        assert not (home / ".local/share/umbra/predict").exists()

        # Duplicate and overlapping callbacks must fail before any writes.
        for extra in (None, {"matcher": "Edit"}):
            data = json.loads(installed)
            group = data["hooks"]["UserPromptSubmit"]
            group.append({**group[0], **(extra or {})})
            config.write_text(json.dumps(data))
            original = config.read_bytes()
            run(native, "doctor", "--setup", code=1)
            setup("--apply", code=1)
            assert config.read_bytes() == original and not ledger.exists() and not cli.exists()
        config.write_text(prior)

        # A missing file in a live client is drift. An absent client is retired
        # without restoring its directory or discarding its original settings.
        for remove in (False, True):
            setup("--apply")
            old = ledger.read_bytes()
            config.unlink()
            setup("--apply", code=1)
            assert ledger.read_bytes() == old and not config.exists()
            shutil.rmtree(config.parent)
            args = ("--remove",) if remove else ()
            assert "Retire" in setup(*args)
            assert ledger.read_bytes() == old
            run(native, "doctor", "--setup", code=1)
            setup(*args, "--apply")
            assert not config.parent.exists()
            backups = list(ledger.parent.glob("removed-*.json"))
            assert len(backups) == 1 and backups[0].stat().st_mode & 0o777 == 0o600
            saved = json.loads(backups[0].read_bytes())
            assert len(saved) == 1 and saved[0]["before"]["text"] == prior
            if not remove:
                run(cli, "doctor", "--setup")
                assert claude.exists() and (plugin / "plugin.json").exists()
                setup("--remove", "--apply")
            assert not ledger.exists() and not cli.exists() and not config.parent.exists()
            config.parent.mkdir()
            config.write_text(prior)

        # Exercise a single supported host and the original Node installer's
        # symlink backup, including rollback after a later write fails.
        with tempfile.TemporaryDirectory(dir=root) as single:
            profile = Path(single).resolve()
            env.update(HOME=str(profile), UMBRA_HOME=str(profile/"isolated"))
            code = profile / "old checkout"
            entry = code / "bin/umbra.mjs"
            entry.parent.mkdir(parents=True)
            entry.write_bytes(b'#!/usr/bin/env node\nimport { main } from "../src/cli.mjs";\n\nmain();\n')
            entry.chmod(0o700)
            launcher = profile / ".local/bin/umbra"
            app = profile / ".local/lib/umbra/umbra-native"
            record = profile / ".local/share/umbra/installation.json"
            hooks = profile / ".codex/hooks.json"
            hooks.parent.mkdir()
            hooks.write_text(prior)
            launcher.parent.mkdir(parents=True)
            app.parent.mkdir(parents=True)
            shutil.copy2(native, app)
            # Refuse unmanaged links. Then model an existing native installation
            # whose rollback record was written by the retired installer.
            launcher.symlink_to(entry)
            run(app, "setup", "--apply",code=1)
            assert launcher.readlink()==entry
            launcher.unlink()
            run(app, "setup", "--apply")
            assert not launcher.is_symlink()
            old = record.read_bytes()
            saved = json.loads(old)
            item = next(r for r in saved if r["file"] == str(launcher))
            item["before"] = {"link":str(entry)}
            old=json.dumps(saved).encode()
            record.write_bytes(old)
            run(launcher, "doctor", "--setup")
            assert record.read_bytes() == old
            for bad in (str(hooks), "../bin/umbra.mjs", str(code/"missing/bin/umbra.mjs")):
                item["before"] = {"link": bad}
                record.write_text(json.dumps(saved))
                run(app, "setup", "--remove", "--apply", code=1)
                assert not launcher.is_symlink()
            record.write_bytes(old)
            wrong = next(r for r in saved if r["file"] == str(hooks))
            item["before"] = {"link": str(entry)}
            wrong["before"] = {"link": str(entry)}
            record.write_text(json.dumps(saved))
            run(app, "setup", "--remove", "--apply", code=1)
            record.write_bytes(old)
            original = entry.read_bytes()
            entry.write_text("changed")
            run(app, "setup", "--remove", "--apply", code=1)
            entry.unlink()
            run(app,"doctor","--setup",code=1)
            source=Path(__file__).resolve().parents[1]
            shutil.copyfile(source/"Cargo.toml", code/"Cargo.toml")
            for layout in ("native", "src"):
                (code/layout).mkdir(exist_ok=True)
                marker = code/layout/"setup.rs"
                shutil.copyfile(source/"src/setup.rs", marker)
                run(app,"doctor","--setup")
                assert "No obsolete link" in run(app,"setup","--remove")
                marker.unlink()
            shutil.copyfile(source/"src/setup.rs", code/"src/setup.rs")
            assert record.read_bytes()==old and not launcher.is_symlink()
            entry.symlink_to(hooks)
            run(app,"setup","--remove","--apply",code=1)
            entry.unlink()
            entry.write_bytes(original)
            entry.chmod(0o700)
            assert record.read_bytes() == old
            assert str(entry) in run(app, "setup", "--remove")
            assert not launcher.is_symlink()
            run("/bin/sh", "-c", 'touch "$HOME/.codex/.umbra-$$.tmp" && exec "$1" setup --remove --apply',
                "fixture", app, code=1)
            assert record.read_bytes() == old and not launcher.is_symlink()
            run(launcher, "doctor", "--setup")
            run(app, "setup", "--remove", "--apply")
            assert launcher.is_symlink() and launcher.readlink() == entry
            assert hooks.read_text() == prior and not record.exists()
            launcher.unlink()
            entry.unlink()
            run(app,"setup","--apply")
            record.write_bytes(old)
            run(app,"setup","--remove","--apply")
            assert hooks.read_text()==prior and not record.exists()
            assert not launcher.exists() and not launcher.is_symlink()
            assert not (profile / ".gemini").exists() and not (profile / ".claude").exists()
    print("Packaged CLI setup, drift, upgrade, migration and removal passed")
