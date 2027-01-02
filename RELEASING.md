# Releasing

Pushing a tag `vX.Y.Z` runs the tests, builds the static binaries and the C libraries for Linux,
creates the GitHub release with its signed checksums, publishes the Docker image and the crates.
Nothing of this runs on ordinary pushes. The website is apart from it: Cloudflare Pages builds it
itself when `master` changes, and it gets the list of releases from GitHub when somebody looks.

## Every release

1. Set the new version in `Cargo.toml`, in both places: `[workspace.package] version` and the
   `drain-core` entry of `[workspace.dependencies]`. Run `cargo check` to update `Cargo.lock`.
2. Add a `## X.Y.Z` section to `CHANGELOG.md`. It becomes the release notes.
3. Run what the workflow leaves out: `cargo test --workspace` on Windows, `cargo clippy
   --workspace --all-targets`, `npm run build` in `site/`, and on Linux with Docker the
   tests with real databases:

   ```sh
   cargo build -p drain-cli -p drain-core --bins --examples --target x86_64-unknown-linux-musl
   DRAIN=$PWD/target/x86_64-unknown-linux-musl/debug/drain ci/live/run.sh
   ```

   `generate:…` runs code for each library in the Docker image of its language. It keeps the packages
   in `$GENERATE_CACHE`, if that is set, and takes another PostgreSQL with `POSTGRES=13`.
   `ci/live/run.sh places:bucket` tries a real bucket, see `ci/live/places.sh`,
   `ci/live/archive-places.sh s3` and `ssh` try archives there, and
   `ci/live/update.sh -` tries `drain update`. `ci/image.sh DRAIN drain:test` builds the Docker
   image, and `ci/live/image.sh drain:test` tries it.

4. Commit, tag and push:

   ```sh
   git tag vX.Y.Z
   git push origin master vX.Y.Z
   ```

The workflow stops before publishing anything if the tag does not match the version, the changelog has
no such section, or a test or build fails. A version on crates.io can be yanked but never replaced.

## Once, for a new repository

* **The key for releases**: `ci/release-key.sh FILE` makes it, sets the secret `RELEASE_KEY` and
  adds the public key to `crates/cli/release-keys.txt`. Without it there is no release. Keep the
  file, away from GitHub: an installed drain only accepts updates that are signed with a key
  it knows. To replace the key, run this again and commit the new public key, but go on
  signing with the old one until most people have that version. If the key was stolen, remove
  its line; then everybody has to install drain again.
* **The Docker image** needs no secret. After the first release, make it public: on GitHub,
  Packages → `drain` → Package settings → Change visibility.
* **Secret `CARGO_REGISTRY_TOKEN`**: a crates.io API token allowed to publish new crates and
  updates. Without it the release is made but the crates are not published.
* **The website** needs no secret. In the Cloudflare account that holds `stegailo.com`: Workers &
  Pages → Create application → Continue to Pages → Import an existing Git repository →
  `StegailoDev/drain`, and there

  | | |
  |---|---|
  | Project name | `drain` |
  | Production branch | `master` |
  | Build command | `npm run build` |
  | Build output directory | `build` |
  | Root directory | `site` |

  Then, in the settings of the project: Build → Build watch paths → include `site/*`, `docs/*`
  and `crates/cli/src/guide.md`, Branch control → Preview branch → None, and Custom domains →
  add `drain.stegailo.com`. A project that was made by uploading files cannot be connected to
  Git later.
