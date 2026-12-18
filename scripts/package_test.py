"""Exercise the extracted product with an empty home, no agent and no user PATH."""
import json
import os
from pathlib import Path
import shutil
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

        run(native, "doctor", "--setup", code=1)
        setup()
        assert not cli.exists() and not ledger.parent.exists()
        setup("--apply")
        run(cli, "doctor", "--setup")
        assert not config.parent.exists() and not plugin.exists()
        run("git", "init", "-q")
        assert "first commit" in run(cli, "predict", "--stats", "--json", code=2)
        run("git", "-c", "user.name=Fixture", "-c", "user.email=f@example.invalid",
            "commit", "--allow-empty", "-qm", "initial")
        assert json.loads(run(cli, "predict", "--stats", "--json"))["mode"] == "shadow"
        config.parent.mkdir()
        plugin.parent.mkdir(parents=True)
        claude.parent.mkdir()
        prior = '{"custom":"Résumé","hooks":{"Stop":[{"command":"echo keep"}]}}\n'
        config.write_text(prior)
        claude.write_text("{")
        original = ledger.read_bytes()
        setup("--apply", code=1)
        assert config.read_text() == prior and ledger.read_bytes() == original
        claude.unlink()
        claude.symlink_to(config)
        setup("--apply", code=1)
        claude.unlink()
        plugin.symlink_to(config.parent)
        setup("--apply", code=1)
        plugin.unlink()
        setup("--apply")
        state = json.loads(config.read_text())
        assert state["custom"] == "Résumé" and state["hooks"]["Stop"][0]["command"] == "echo keep"
        assert len(state["hooks"]["Stop"]) == 2 and (plugin / "plugin.json").is_file()
        assert claude.exists() and ledger.stat().st_mode & 0o777 == 0o600
        assert "Already current" in setup("--apply")
        run(cli, "doctor", "--setup")
        # A replacement at the stable location must preserve settings and the original backup.
        replacement = native.with_suffix(".new")
        shutil.copy2(native, replacement)
        os.replace(replacement, native)
        assert "Already current" in setup("--apply")
        original = ledger.read_bytes()
        installed = config.read_bytes()
        config.write_text("{}")
        setup("--remove", "--apply", code=1)
        setup("--apply", code=1)
        run(cli, "doctor", "--setup", code=1)
        assert ledger.read_bytes() == original and cli.exists() and config.read_text() == "{}"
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
        # Check the prior installer's real format, including JS hashing and quoting.
        node = shutil.which("node")
        subprocess.run([node, Path(__file__).resolve().parent / "install.mjs"], cwd=home,
                       env=env, check=True, capture_output=True, timeout=15)
        run(native, "doctor", "--setup")
        setup("--remove", "--apply")
        assert config.read_text() == prior and not cli.exists()
        assert not (home / ".local/share/umbra/predict").exists()

        # Exercise a single supported host and the original Node installer's
        # symlink backup, including rollback after a later write fails.
        with tempfile.TemporaryDirectory(dir=root) as single:
            profile = Path(single).resolve()
            env.update(HOME=str(profile), UMBRA_HOME=str(profile/"isolated"))
            code = profile / "old checkout"
            source = Path(__file__).resolve().parents[1]
            for folder in ("bin", "integrations", "scripts"):
                shutil.copytree(source / folder, code / folder)
            entry = code / "bin/umbra.mjs"
            launcher = profile / ".local/bin/umbra"
            app = profile / ".local/lib/umbra/umbra-native"
            record = profile / ".local/share/umbra/installation.json"
            hooks = profile / ".codex/hooks.json"
            hooks.parent.mkdir()
            hooks.write_text(prior)
            launcher.parent.mkdir(parents=True)
            app.parent.mkdir(parents=True)
            shutil.copy2(native, app)
            launcher.symlink_to(entry)
            run(node, code / "scripts/install.mjs")
            assert not launcher.is_symlink()
            old = record.read_bytes()
            saved = json.loads(old)
            item = next(r for r in saved if r["file"] == str(launcher))
            assert item["before"] == {"link": str(entry)}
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
            entry.write_bytes(original)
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
            assert not (profile / ".gemini").exists() and not (profile / ".claude").exists()
    print("Packaged CLI setup, drift, upgrade, migration and removal passed")
