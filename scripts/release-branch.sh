#!/usr/bin/env bash
# Move the release branches: main -> staging -> prod.
#
#   scripts/release-branch.sh status             what each branch holds
#   scripts/release-branch.sh cut [<commit>]     staging moves to main, or to an older commit of main
#   scripts/release-branch.sh release            prod moves to staging, and its version is released
#   scripts/release-branch.sh release-fix        a fix already merged into prod is released
#
# cut, release and release-fix only say what they would do. Add --apply to push.
# release needs the gh command, to see that the checks of staging passed; --unchecked leaves that out.
#
# A branch only ever moves forward, to a commit that was on the branch before it. So a fix made on staging
# or prod must be merged back (with a merge commit) before the next cut: until then the cut is refused.
# Pushing the tag v<version> starts .github/workflows/release.yml, which publishes the release.
set -euo pipefail

remote="${RELEASE_REMOTE:-origin}"
manifest=crates/core/engine/Cargo.toml

die() {
  echo "error: $*" >&2
  exit 1
}

# The commit of a branch on the remote, or nothing if there is no such branch.
tip() { git rev-parse -q --verify "refs/remotes/$remote/$1^{commit}" || true; }

version_at() { git show "$1:$manifest" | awk -F '"' '/^version/ && !found { found = $2 } END { print found }'; }

show() { git log -1 --format='%h %cs %s' "$1"; }

# require_inside <branch> <commit> <name>: every commit of <branch> is in <commit>.
require_inside() {
  local from
  from="$(tip "$1")"
  [ -n "$from" ] || return 0
  if ! git merge-base --is-ancestor "$from" "$2"; then
    echo "$1 has commits that $3 does not:" >&2
    git log --no-merges --format='  %h %s' "$2..$from" >&2
    die "merge $1 back first, with a merge commit"
  fi
}

# The version must be x.y.z, and higher than every version released so far.
require_new_version() {
  [[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "the version '$1' is not x.y.z"
  local newest
  newest="$(git ls-remote --tags --refs "$remote" 'v*' | sed -nE 's#.*refs/tags/v([0-9]+\.[0-9]+\.[0-9]+)$#\1#p' | sort -V | tail -n 1)"
  [ -n "$newest" ] || return 0
  if [ "$1" = "$newest" ] || [ "$(printf '%s\n' "$1" "$newest" | sort -V | tail -n 1)" != "$1" ]; then
    die "version $1 is not higher than the released $newest: raise it in $manifest first"
  fi
}

# The newest run of a workflow on a commit: success, failure, in_progress..., or "none".
run_result() {
  gh api "repos/{owner}/{repo}/actions/workflows/$1/runs?head_sha=$2&per_page=1" \
    --jq '.workflow_runs[0] | if . == null then "none" else .conclusion // .status end'
}

# Whether a changed file is one that ci.yml does not run for. The same list as paths-ignore there.
ignored_by_ci() {
  case "$1" in
    *.md | docs | docs/* | .github/FUNDING.yml) return 0 ;;
    */*) return 1 ;;
    LICENSE*) return 0 ;;
    *) return 1 ;;
  esac
}

# require_tested_code <commit>: a commit without a CI run differs only in files CI ignores from the last
# commit before it that CI passed. A run of a pull request does not count: it tests a merge, on Linux only.
require_tested_code() {
  local passed candidate base="" changed file
  passed="$(gh api 'repos/{owner}/{repo}/actions/workflows/ci.yml/runs?status=success&per_page=100' \
    --jq '.workflow_runs[] | select(.event != "pull_request") | .head_sha')"
  for candidate in $(git rev-list --first-parent "$1"); do
    if grep -qx "$candidate" <<< "$passed"; then
      base="$candidate"
      break
    fi
  done
  [ -n "$base" ] || die "CI has not run on staging, and no commit before it has passed CI"
  changed="$(git diff --name-only --no-renames --ignore-submodules=none "$base" "$1")"
  while IFS= read -r file; do
    [ -z "$file" ] || ignored_by_ci "$file" \
      || die "CI has not run on staging, and $file changed since ${base:0:9}, the last commit that passed it"
  done <<< "$changed"
}

# CI has no run for a commit that only touches files it ignores. The release workflow always has one.
require_passed() {
  local release ci
  release="$(run_result release.yml "$1")"
  ci="$(run_result ci.yml "$1")"
  [ "$release" = success ] || die "the release checks and packages of staging have not passed: $release"
  case "$ci" in
    success) ;;
    none) require_tested_code "$1" ;;
    *) die "CI on staging has not passed: $ci" ;;
  esac
}

push() {
  if [ "$apply" = true ]; then
    git push --atomic "$remote" "$@"
  else
    echo "would push: $*"
    echo "nothing was pushed; add --apply to do it"
  fi
}

apply=false
unchecked=false
arguments=()
for argument in "$@"; do
  case "$argument" in
    --apply) apply=true ;;
    --unchecked) unchecked=true ;;
    *) arguments+=("$argument") ;;
  esac
done
set -- "${arguments[@]+"${arguments[@]}"}"

command="${1:-}"
case "$command" in
  status | cut | release | release-fix) ;;
  *)
    sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac

[ "$(git rev-parse --is-shallow-repository)" = false ] || die "this clone is shallow: run git fetch --unshallow first"
git fetch -q --prune --no-tags --no-recurse-submodules "$remote" "+refs/heads/*:refs/remotes/$remote/*"

case "$command" in
  status)
    for branch in main staging prod; do
      commit="$(tip "$branch")"
      if [ -n "$commit" ]; then
        echo "$branch $(version_at "$commit"): $(show "$commit")"
      else
        echo "$branch does not exist yet"
      fi
    done
    for branch in staging prod; do
      commit="$(tip "$branch")"
      if [ -n "$commit" ]; then
        echo "$branch commits that main does not have: $(git rev-list --count --no-merges "$(tip main)..$commit")"
      fi
    done
    ;;
  cut)
    main="$(tip main)"
    commit="$(git rev-parse -q --verify "${2:-$main}^{commit}")" || die "no commit ${2:-}"
    git merge-base --is-ancestor "$commit" "$main" || die "$2 is not on main"
    require_inside staging "$commit" "the chosen commit of main"
    require_inside prod "$commit" "the chosen commit of main"
    version="$(version_at "$commit")"
    require_new_version "$version"
    echo "staging becomes $version: $(show "$commit")"
    push "$commit:refs/heads/staging"
    ;;
  release)
    commit="$(tip staging)"
    [ -n "$commit" ] || die "there is no staging branch"
    require_inside prod "$commit" staging
    require_inside staging "$(tip main)" main
    version="$(version_at "$commit")"
    require_new_version "$version"
    [ "$unchecked" = true ] || require_passed "$commit"
    echo "prod becomes $version: $(show "$commit")"
    push "$commit:refs/heads/prod" "$commit:refs/tags/v$version"
    ;;
  release-fix)
    commit="$(tip prod)"
    [ -n "$commit" ] || die "there is no prod branch"
    version="$(version_at "$commit")"
    require_new_version "$version"
    echo "prod is released as $version: $(show "$commit")"
    push "$commit:refs/tags/v$version"
    ;;
esac
