# Sourced by the build scripts: sets VERSION.
# Tag pipeline: version = tag without "v" and must match Cargo.toml. Otherwise: <Cargo version>-dev.<commit>.
CARGO_VERSION=$(tr -d '\r' < Cargo.toml | sed -n 's/^version *= *"\(.*\)"/\1/p' | head -n1)
if [ -n "${CI_COMMIT_TAG:-}" ]; then
    VERSION=${CI_COMMIT_TAG#v}
    if [ "${VERSION%%-*}" != "$CARGO_VERSION" ]; then
        echo "Tag $CI_COMMIT_TAG does not match version $CARGO_VERSION in Cargo.toml (and gui/Cargo.toml)" >&2
        exit 1
    fi
else
    VERSION="$CARGO_VERSION-dev.${CI_COMMIT_SHORT_SHA:-local}"
fi
