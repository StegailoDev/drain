# Releasing

Pushing a tag `vX.Y.Z` runs the tests, builds the static binaries and the C libraries for Linux,
creates the GitHub release with its checksums, publishes the crates and updates the website. Nothing
runs on ordinary pushes.

## Every release

1. Set the new version in `Cargo.toml`, in both places: `[workspace.package] version` and the
   `drain-core` entry of `[workspace.dependencies]`. Run `cargo check` to update `Cargo.lock`.
2. Add a `## X.Y.Z` section to `CHANGELOG.md`. It becomes the release notes.
3. Run what the workflow leaves out: `cargo test --workspace` on Windows, `cargo clippy
   --workspace --all-targets`, `npm run build` in `site/`, and on Linux with Docker the
   tests with real databases:

   ```sh
   cargo build -p drain-cli --target x86_64-unknown-linux-musl
   DRAIN=$PWD/target/x86_64-unknown-linux-musl/debug/drain ci/live/run.sh
   ```

   `ci/live/run.sh places:bucket` tries a real bucket, see `ci/live/places.sh`.

4. Commit, tag and push:

   ```sh
   git tag vX.Y.Z
   git push origin master vX.Y.Z
   ```

The workflow stops before publishing anything if the tag does not match the version, the changelog has
no such section, or a test or build fails. A version on crates.io can be yanked but never replaced.

## Once, for a new repository

* **Secret `CARGO_REGISTRY_TOKEN`**: a crates.io API token allowed to publish new crates and
  updates. Without it the release is made but the crates are not published.
* **Secrets `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID`**: the account that holds
  `stegailo.com`, and a token with the permission *Account → Cloudflare Pages → Edit*.
* **Domain**: after the first deployment, in the Cloudflare dashboard, Pages → `drain` → Custom
  domains → add `drain.stegailo.com`.
