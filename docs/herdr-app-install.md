# The Central in herdr-app

How to add the Central panel and its button in the `noir` layout to herdr-app. People and agents
run the same commands, from the root of this checkout.

## New machine

1. herdr-app, opened once so that `~/.config/herdr-app` exists.
2. gentle-shell: `npm i -g gentle-pi`. Under mise it belongs to one node version, so after a node
   upgrade run `npm i -g gentle-pi && mise reshim`.
3. The official Rust toolchain (rustup or mise): `.cargo/config.toml` passes a linker flag that only
   LLD takes, and the GNU ld of a distro's Rust rejects it.
4. The CLI: `cargo install --path crates/cli --locked`. Add `--root ~/.local` to land in
   `~/.local/bin`. With Rust from mise, use `mise x rust -- cargo install ...`.

## Install and check

```sh
vesapa-galaxy herdr install
vesapa-galaxy herdr status   # exit 0, or 3 when something is missing
herdr-app status             # must show "errors": []
vesapa-galaxy start          # the daemon, if it is not running
```

Running `install` again is safe, and is how to update. The words in `vesapa-galaxy herdr status`:

| Word | Meaning |
|------|---------|
| `installed` | Up to date. |
| `linked` | Panel only: a symlink to a checkout. `install` and `uninstall` leave it alone. |
| `outdated`, `missing` | Run `install`. |
| `needs attention (...)` | See [When a file does not match](#when-a-file-does-not-match). |
| `no noir layout` | Button only: there is no `layouts/noir.json`, so only the panel is installed. Status stays at 3. That is expected: do not retry. |

Text inside the `vesapa-galaxy:begin` / `vesapa-galaxy:end` markers is replaced on every install.
Do not edit there.

## Undo

`vesapa-galaxy herdr uninstall`. If it says `kept in <dir>`, the panel folder had other files: move
that folder out of `mods/` before installing again. The previous version of every file changed is in
`~/.local/state/vesapa-galaxy/backups/herdr-app-*`.

## When a file does not match

The error names the file and leaves every file as it was. Fix the cause, then repeat the command.
Never force it by editing markers.

| Error | What to do |
|-------|------------|
| `does not match` in a mod | The noir mods moved on. Either restore the quoted line in that file, or update the insertion in `crates/cli/src/herdr/edits.rs` and reinstall the CLI. |
| `does not match` in `layouts/noir.json` | The layout needs exactly one node with id `work`: the one with the tabs and panes. Give it that id. |
| `invalid JSON` | Fix the syntax of `layouts/noir.json` at that line. |
| `failed to read` | A noir mod is missing. Restore that file from git or a backup. |
| `invalid vesapa-galaxy markers` | The markers were damaged. Restore that file from git or a backup. |
| `was edited by hand` | It has a Central button outside the markers. See the next section. |
| `conflict` in `mods/vesapa-orchestrator` | That panel is not the installer's. Move it out of `mods/`. |
| `conflict` in `layouts/noir.json` | Its `stage` is not the installer's. Put the `work` node back in place of `stage`. |
| `changed meanwhile` | Something saved the file during the run. Just repeat. |

## From a hand-made button to the installer's

1. Copy each file that the error names to a folder outside `~/.config/herdr-app`.
2. Remove only the Central code from it: `git diff` shows it if `~/.config/herdr-app` is a git repo.
   Keep the machine's own changes, like its identity.
3. Leave `layouts/noir.json` as it is: the `stage` is recognised.
4. Run `vesapa-galaxy herdr install`. It stops at the first file, so repeat until none is left.
