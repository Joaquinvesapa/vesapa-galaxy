# Contributing

Thanks for taking a look. Issues and pull requests from forks are welcome.

## What to expect

This is a personal project. Only the owner pushes to the repository and merges. A pull request may be closed, or its idea
rewritten in another way, without being merged. That says nothing about its quality: sometimes it just does not fit where the
project is going. For anything bigger than a small fix, open an issue first, so you do not work for nothing.

## Reporting a bug

Open an issue with:

- what you ran, what you expected, and what happened, with the full error message;
- the output of `vesapa-galaxy --version`, `hc --version`, and the version of `agy` or `claude` if it is about a worker;
- the smallest steps that make it happen again.

Remove anything private before you paste it. `vesapa-galaxy map --no-open` prints an address with a secret token, and prompts,
`meta.json` files and `--json` outputs contain paths and names of your projects.

## Sending a pull request

1. Fork the repository and work on a branch.
2. Keep it to one thing, and follow the style of the code around it.
3. Add a test that fails without your change. For a bug, start with the test that shows it.
4. Run the checks (CI runs them on every push and pull request; a pull request must pass all of them):

   ```sh
   cargo fmt --check
   cargo clippy --all-targets --no-deps -- -D warnings
   cargo test --no-fail-fast
   node --test web/map/galaxy.test.mjs
   ```

   If you changed how the map looks or moves, run `node web/map/check.mjs` too.
5. Write commit messages like `fix(close): say which worktree is locked`, and say in the pull request what you ran.

[docs/development.md](docs/development.md) explains the setup, the tests and the conventions.

## License

The code is under the [MIT license](LICENSE), and so is what you contribute.
