#!/usr/bin/env bash
set -euo pipefail

repo=lapismd/terminal-host
host=https://code.ju.ma
api=$host/api/v1
repository=$api/repos/$repo
registry=$host/api/packages/lapismd/cargo
commit=${GITHUB_SHA:?}
crates=(lapis-terminal-service lapis-terminal-rex)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

test "${GITHUB_REPOSITORY:?}" = "$repo"
test "${GITHUB_EVENT_NAME:?}" = workflow_dispatch
test "${GITHUB_REF:?}" = refs/heads/main
test "${EXPECTED_SHA:?}" = "$commit"
test "$(git rev-parse HEAD)" = "$commit"
test -z "$(git status --porcelain)"

request() {
  curl --silent --show-error --fail-with-body --max-time 30 "$@"
}

authorized() {
  local token=$1
  shift
  request --config <(printf 'header = "Authorization: Bearer %s"\n' "$token") "$@"
}

require_main() {
  request "$repository/branches/main" |
    jq -e --arg sha "$commit" '.protected and .commit.id == $sha' > /dev/null
  request "$repository/commits/$commit/statuses?limit=100" |
    jq -e '[.[] | select(.context == "Rust service CI / Verify Rust service (push)")] | max_by(.id) | .status == "success"' > /dev/null
}

grant() {
  local value
  value=$(authorized "${ACTIONS_ID_TOKEN_REQUEST_TOKEN:?}" --get \
    --data-urlencode "audience=$1" "${ACTIONS_ID_TOKEN_REQUEST_URL:?}" |
    jq -er '.value | select(length > 0)')
  printf '::add-mask::%s\n' "$value" >&2
  printf '%s' "$value"
}

require_main
metadata=$(cargo metadata --locked --no-deps --format-version 1)
version=$(jq -er '[.packages[].version] | unique | select(length == 1) | .[0]' <<< "$metadata")
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
jq -e '(.packages | map(.name) | sort) == ["lapis-terminal-rex","lapis-terminal-service"] and all(.packages[]; .publish == ["lapismd"])' <<< "$metadata" > /dev/null
directory=$(jq -er '.target_directory' <<< "$metadata")/package
cargo package --workspace --registry lapismd --locked

for name in "${crates[@]}"; do
  file=$name-$version.crate
  tar -xOf "$directory/$file" "$name-$version/.cargo_vcs_info.json" |
    jq -e --arg sha "$commit" --arg path "crates/$name" \
      '.git.sha1 == $sha and .git.dirty != true and .path_in_vcs == $path' > /dev/null
done
if [[ "${PUBLISH_CARGO:?}" == false ]]; then
  printf 'Qualified both Terminal Host Cargo archives at %s\n' "$commit"
  exit 0
fi
test "$PUBLISH_CARGO" = true
for pending in .changeset/*.md; do
  if [[ -f "$pending" && "$pending" != .changeset/README.md ]]; then
    printf 'Consume pending Changeset before publishing: %s\n' "$pending" >&2
    exit 1
  fi
done

tag=terminal-host@$version
tag_url=$repository/tags/terminal-host%40$version
release_url=$repository/releases/tags/terminal-host%40$version
tag_status=$(curl -sS --max-time 30 -w '%{http_code}' -o "$scratch/tag" "$tag_url")
case "$tag_status" in
  200) jq -e --arg sha "$commit" '.commit.sha == $sha' "$scratch/tag" > /dev/null ;;
  404) ;;
  *) printf 'Tag lookup failed: HTTP %s\n' "$tag_status" >&2; exit 1 ;;
esac

missing=()
for name in "${crates[@]}"; do
  file=$name-$version.crate
  address=$registry/api/v1/crates/$name/$version/download
  status=$(curl -sS --max-time 30 -w '%{http_code}' -o "$scratch/$file" "$address")
  case "$status" in
    200) cmp "$scratch/$file" "$directory/$file" ;;
    404) missing+=(-p "$name") ;;
    *) printf 'Cargo lookup for %s failed: HTTP %s\n' "$name" "$status" >&2; exit 1 ;;
  esac
done

require_main
package_token=$(grant "${RELEASE_PACKAGE_AUDIENCE:?}")
repo_token=$(grant "${RELEASE_REPOSITORY_AUDIENCE:?}")
if (( ${#missing[@]} )); then
  CARGO_REGISTRIES_LAPISMD_TOKEN="Bearer $package_token" \
    cargo publish "${missing[@]}" --registry lapismd --locked --no-verify
fi
for name in "${crates[@]}"; do
  file=$name-$version.crate
  request "$registry/api/v1/crates/$name/$version/download" -o "$scratch/$file"
  cmp "$scratch/$file" "$directory/$file"
  record=$api/packages/lapismd/cargo/$name/$version
  linked=$(authorized "$package_token" "$record" | jq -r '.repository.full_name // empty')
  if [[ -z "$linked" ]]; then
    authorized "$package_token" -X POST "$api/packages/lapismd/cargo/$name/-/link/terminal-host" >/dev/null
  fi
  authorized "$package_token" "$record" |
    jq -e --arg repo "$repo" '.repository.full_name == $repo' >/dev/null
done

if [[ "$tag_status" == 404 ]]; then
  jq -n --arg tag "$tag" --arg sha "$commit" '{tag_name:$tag,target:$sha}' |
    authorized "$repo_token" -H 'Content-Type: application/json' --data-binary @- "$repository/tags" >/dev/null
fi
request "$tag_url" | jq -e --arg sha "$commit" '.commit.sha == $sha' >/dev/null

body=$(printf "Protected main source: \`%s\`\n\n" "$commit"
  for name in "${crates[@]}"; do
    file=$name-$version.crate
    sha=$(sha256sum "$directory/$file" | cut -d ' ' -f 1)
    printf -- "- \`%s\` \`%s\`\n" "$sha" "$file"
  done)
release_status=$(curl -sS --max-time 30 -w '%{http_code}' -o "$scratch/release" \
  --config <(printf 'header = "Authorization: Bearer %s"\n' "$repo_token") "$release_url")
case "$release_status" in
  200) ;;
  404)
    jq -n --arg tag "$tag" --arg sha "$commit" --arg body "$body" \
      '{name:$tag,tag_name:$tag,target_commitish:$sha,body:$body,draft:true}' |
      authorized "$repo_token" -H 'Content-Type: application/json' --data-binary @- "$repository/releases" > "$scratch/release"
    ;;
  *) printf 'Release lookup failed: HTTP %s\n' "$release_status" >&2; exit 1 ;;
esac
jq -e --arg body "$body" '.body == $body' "$scratch/release" >/dev/null
id=$(jq -er '.id' "$scratch/release")
for name in "${crates[@]}"; do
  file=$name-$version.crate
  if ! jq -e --arg file "$file" 'any(.assets[]?; .name == $file)' "$scratch/release" > /dev/null; then
    authorized "$repo_token" -F "attachment=@$directory/$file" "$repository/releases/$id/assets?name=$file" > /dev/null
  fi
done
if jq -e '.draft' "$scratch/release" >/dev/null; then
  authorized "$repo_token" -X PATCH -H 'Content-Type: application/json' --data '{"draft":false}' "$repository/releases/$id" > /dev/null
fi
request "$release_url" > "$scratch/release"
jq -e '.draft == false' "$scratch/release" >/dev/null
for name in "${crates[@]}"; do
  file=$name-$version.crate
  download=$(jq -er --arg file "$file" '.assets[] | select(.name == $file) | .browser_download_url' "$scratch/release")
  [[ "$download" == "$host/"* ]]
  request "$download" -o "$scratch/asset"
  cmp "$scratch/asset" "$directory/$file"
done
