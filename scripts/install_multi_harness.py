#!/usr/bin/env python3
"""
Flowrail Multi-Harness Plugin Installer
Configures and links Flowrail across:
- Claude Code & Claude Desktop (~/.claude, ~/.claude.json)
- OpenAI Codex (~/.codex, ~/.codex/config.toml)
- OpenCode (~/.opencode, ~/.opencode.json)
- Antigravity / Gemini CLI (~/.gemini)
- Universal Agent Kernel (~/.agents/skills)
"""

import os
import sys
import json
import shutil
import tempfile
from pathlib import Path

def _reserve_backup_path(dest: Path) -> Path:
    backup_root = dest.parent.parent / ".flowrail-backups" / dest.parent.name
    backup_root.mkdir(parents=True, exist_ok=True)
    backup_dir = Path(
        tempfile.mkdtemp(prefix=f"{dest.name}.flowrail-backup-", dir=str(backup_root))
    )
    return backup_dir / dest.name

def link_safe(src: Path, dest: Path, label: str, replace: bool = False):
    try:
        dest.parent.mkdir(parents=True, exist_ok=True)
        if dest.is_symlink() and dest.resolve() == src.resolve():
            print(f"  [ALREADY LINKED] {label}: {dest}")
            return
        if dest.is_symlink() or dest.exists():
            # A same-named destination is not necessarily ours; never destroy it unasked.
            if not replace:
                print(f"  [SKIP] {label}: {dest} already exists and is not a Flowrail link; leaving it untouched (rerun with --force to replace it, with backup)")
                return
            backup = _reserve_backup_path(dest)
            try:
                shutil.move(str(dest), str(backup))
            except Exception:
                backup.parent.rmdir()
                raise
            try:
                dest.symlink_to(src)
            except Exception:
                shutil.move(str(backup), str(dest))
                backup.parent.rmdir()
                raise
            print(f"  [OK] Linked {label}: {dest} -> {src} (previous content backed up to {backup})")
            return
        dest.symlink_to(src)
        print(f"  [OK] Linked {label}: {dest} -> {src}")
    except Exception as e:
        print(f"  [WARN] Failed to link {label} ({dest}): {e}", file=sys.stderr)

def install_skills(source_skills_dir: Path, target_skills_dir: Path, harness_name: str, replace: bool = False):
    if not source_skills_dir.exists():
        return
    for item in source_skills_dir.iterdir():
        if item.is_dir() and (item / "SKILL.md").exists():
            dest = target_skills_dir / item.name
            link_safe(item, dest, f"{harness_name} skill ({item.name})", replace=replace)

def setup_claude(root_dir: Path, replace: bool = False):
    home = Path.home()
    claude_dir = home / ".claude"
    claude_json_path = home / ".claude.json"
    
    print("\n--- [1/5] Configuring Claude Code & Claude Desktop ---")
    if claude_dir.exists():
        plugins_dir = claude_dir / "plugins"
        skills_dir = claude_dir / "skills"
        link_safe(root_dir, plugins_dir / "flowrail", "Claude Plugin", replace=replace)
        install_skills(root_dir / "skills", skills_dir, "Claude", replace=replace)
    else:
        print("  ~/.claude directory not present, skipping skills symlink.")

    # Update ~/.claude.json if present
    if claude_json_path.exists():
        try:
            with open(claude_json_path, "r", encoding="utf-8") as f:
                data = json.load(f)
            mcp_servers = data.setdefault("mcpServers", {})
            mcp_servers["flowrail"] = {
                "command": "flowrail",
                "args": ["mcp"]
            }
            with open(claude_json_path, "w", encoding="utf-8") as f:
                json.dump(data, f, indent=2)
            print(f"  [OK] Registered flowrail MCP in {claude_json_path}")
        except Exception as e:
            print(f"  [WARN] Could not update {claude_json_path}: {e}", file=sys.stderr)

def setup_codex(root_dir: Path, replace: bool = False):
    home = Path.home()
    codex_dir = home / ".codex"
    print("\n--- [2/5] Configuring OpenAI Codex ---")
    if codex_dir.exists():
        plugins_dir = codex_dir / "plugins"
        skills_dir = codex_dir / "skills"
        link_safe(root_dir, plugins_dir / "flowrail", "Codex Plugin", replace=replace)
        install_skills(root_dir / "skills", skills_dir, "Codex", replace=replace)

        config_toml = codex_dir / "config.toml"
        if config_toml.exists():
            content = config_toml.read_text(encoding="utf-8")
            if "[mcp_servers.flowrail]" not in content:
                snippet = (
                    "\n[mcp_servers.flowrail]\n"
                    'command = "flowrail"\n'
                    'args = ["mcp"]\n'
                    "startup_timeout_sec = 30.0\n"
                    "tool_timeout_sec = 450.0\n"
                )
                config_toml.write_text(content + snippet, encoding="utf-8")
                print(f"  [OK] Appended flowrail MCP server to {config_toml}")
            else:
                print(f"  [ALREADY REGISTERED] flowrail in {config_toml}")

def setup_opencode(root_dir: Path, replace: bool = False):
    home = Path.home()
    opencode_json_path = home / ".opencode.json"
    print("\n--- [3/5] Configuring OpenCode ---")
    data = {}
    if opencode_json_path.exists():
        try:
            with open(opencode_json_path, "r", encoding="utf-8") as f:
                data = json.load(f)
            if not isinstance(data, dict):
                raise ValueError("top-level JSON value is not an object")
        except Exception as e:
            # An existing config we cannot parse must never be replaced by a fresh one.
            print(f"  [ERROR] Existing {opencode_json_path} is unreadable or invalid ({e}); leaving it untouched. Fix or remove the file and re-run.", file=sys.stderr)
            return
    mcp_servers = data.setdefault("mcpServers", {})
    mcp_servers["flowrail"] = {
        "command": "flowrail",
        "args": ["mcp"],
        "type": "stdio"
    }
    tmp_path = opencode_json_path.with_name(opencode_json_path.name + ".tmp")
    try:
        with open(tmp_path, "w", encoding="utf-8") as f:
            json.dump(data, f, indent=2)
        os.replace(tmp_path, opencode_json_path)
        print(f"  [OK] Registered flowrail in {opencode_json_path}")
    except Exception as e:
        print(f"  [WARN] Could not update {opencode_json_path}: {e}", file=sys.stderr)
        try:
            tmp_path.unlink(missing_ok=True)
        except OSError:
            pass

def setup_antigravity(root_dir: Path, replace: bool = False):
    home = Path.home()
    gemini_dir = home / ".gemini"
    print("\n--- [4/5] Configuring Antigravity & Gemini CLI ---")
    if gemini_dir.exists():
        plugins_dir = gemini_dir / "config" / "plugins"
        skills_dir = gemini_dir / "config" / "skills"
        link_safe(root_dir, plugins_dir / "flowrail", "Antigravity Plugin", replace=replace)
        install_skills(root_dir / "skills", skills_dir, "Antigravity", replace=replace)

def setup_universal_agents(root_dir: Path, replace: bool = False):
    home = Path.home()
    agents_dir = home / ".agents"
    print("\n--- [5/5] Configuring Universal Agent Kernel ---")
    skills_dir = agents_dir / "skills"
    install_skills(root_dir / "skills", skills_dir, "Agent Kernel", replace=replace)

def main():
    root_dir = Path(__file__).resolve().parent.parent
    replace = "--force" in sys.argv[1:]
    print(f"Flowrail Multi-Harness Installer Root: {root_dir}")
    setup_claude(root_dir, replace=replace)
    setup_codex(root_dir, replace=replace)
    setup_opencode(root_dir, replace=replace)
    setup_antigravity(root_dir, replace=replace)
    setup_universal_agents(root_dir, replace=replace)
    print("\nAll agent harnesses configured successfully!")

if __name__ == "__main__":
    main()
