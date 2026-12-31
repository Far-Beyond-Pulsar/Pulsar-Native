# GitHub Actions Scripts

## generate_release_notes.py

Generates structured release notes using GitHub Models API based on commit history.

### How It Works

The script uses GitHub's official Models API to analyze commit messages and generate categorized release notes. It automatically:
- Categorizes changes into Features, Improvements, Bug Fixes, Documentation, and Internal
- Merges similar commits into concise entries
- Focuses on user-facing changes
- Outputs clean markdown for GitHub releases

### Required sections

The body of every release has **Known Incompatibilities** and **Migration Steps**. The model is told to
base them on the commits, so put anything an upgrade breaks, or asks of the user, in the commit body on a
line that starts with `BREAKING CHANGE:`, `Migration:`, `Incompatible:` or `Known issue:`. If the model
leaves a section out, the script adds it and says that it was not assessed. `upgrade_sections.py` holds this.

The tests run with `python -m unittest discover -s .github/scripts`.

### Authentication

The script requires a Personal Access Token (PAT) with GitHub Copilot access. Set up:

1. Go to GitHub Settings → Developer Settings → Personal Access Tokens (Fine-grained)
2. Create a token with the `models` scope (read permission)
3. Add it as a repository secret named `CI_COPILOT_TOKEN` at:
   `Settings → Secrets and variables → Actions → New repository secret`

**Note:** Your GitHub account must have an active Copilot subscription (Pro, Pro+, Business, or Enterprise) to use the Models API.

### Model Selection

By default, the script uses `gpt-4o`. You can change the model by adding `--model` parameter:
- `gpt-4o` (default) - Best quality
- `gpt-4o-mini` - Faster, lower cost
- Other available models at https://models.github.ai/catalog/models

### Fallback Behavior

If the GitHub Models API request fails, `compose_release_body.py` writes the list of commits since the
previous tag, or a placeholder when there is no such list or it does not fit. Both get the two required
sections, filled from the same lines of the commit bodies.

### Dependencies

- Python 3.11+
- requests

These are automatically installed by the workflow.
