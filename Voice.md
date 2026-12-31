# Voice

How to write the Pulsar documentation. The pages live in the docs repository, mounted here as `docs/`; folder names
below are under `docs/public/docs/`. The model page is `docs/public/docs/guides/game-dev/animation.md`. When this file does not settle a question, do what that page does.

## Readers

- **User guides** (`guides/`, `getting-started/`, `core-concepts/`): someone making a game. They may be new to engines, and may arrive from search in the middle of a task.
- **Developer pages** (`engine-dev/`): a programmer working on the engine. They know Rust, but not this subsystem or its words.

Many readers do not have English as their first language.

## Principles

1. **Explain before you use.** Define a term where it first appears.
2. **Say why, then how.** Before a step or rule, say what it is for and what goes wrong without it.
3. **Plain, full sentences.** Formal but not stiff: no slang, jokes or sales talk, and no note fragments.
4. **Speak to "you".**
5. **Text carries the meaning.** A screenshot, table or code block supports the text and never replaces it.
6. **Be honest.** State limits, defaults that surprise, and what was not tried.

## Sentences

- Aim for under 25 words; split anything over 30. One main idea per sentence.
- Use active voice and name who acts.
  Before: "The key is filled in between." After: "The engine fills in the movement between keys."
- Use the present tense. Before: "A message will be shown." After: "A message says what was made."
- Put the condition or goal before the action. Before: "Click **+** if you want an event." After: "To add an event, click **+**."
- Use "you", not "we", "let's" or "the user".
- Do not use contractions.
- Write out "for example" and "that is", not "e.g." or "i.e.". Avoid "etc."; say what the list contains.
- Use British spelling: behaviour, colour, centimetres, modelled.
- No comma before the last "and" in a simple list ("length, frame rate and skeleton"). Add one only to prevent a misreading.
- Do not chain clauses with semicolons or dashes, and keep asides in brackets rare.
- Keep one name for one thing. If there are two, give both once ("a **sequence**, also called a clip"), then stay with one.
- Do not let "this" or "it" point at a whole earlier idea. Name the thing.
- Break up noun stacks. Before: "plugin component class registration table". After: "the table that registers a plugin's component classes".
- Expand an abbreviation at first use: "continuous integration (CI)".
- Give units with numbers, and say what a value means: "2 is twice as fast, 0.5 is half".

## Terms

Bold a term where you define it, once per page. Define it in the sentence itself, not in a footnote or a link alone.

- Before: "Add a notify on the lane."
- After: "A **notify** is an event at a point in the clip, such as a footstep."

## Why, then how

- Before: "Create a blend space and add the samples."
- After: "Switching straight from the Idle clip to the Walk clip would make the character jump from one pose to the other. A **blend space** avoids that. ... In the Files drawer, right-click and choose **New > Animation > Blend Space**."

For a setting that must be changed, give the symptom: "Set both **Playing** and **Playback Rate**, or nothing moves."

Keep the reason short, usually one to three sentences. Do not pad a step that explains itself ("Save.").

## Page structure

- Open with one paragraph, before any `##` heading, that says what the thing is and what the page covers or produces. No "Welcome" or "In this article we will".
- If the page needs several new terms, explain them together next.
- If steps depend on each other, say in what order and why before the first step.
- Order sections as the reader works or needs them.
- Keep paragraphs to about two to five sentences on one topic.
- New headings use sentence case, have no end punctuation and say what the section does ("Make a blend space"). Do not reword existing headings.
- Use numbered lists for steps in order, bulleted lists for unordered items, and tables for several items with the same attributes.
- Introduce every list, table and code block with a sentence.
- One action per step, or a few small ones on the same control. Start with the verb, or with the place: "In the Files drawer, right-click..."
- Say what the reader sees afterwards when that confirms success.

## Formatting

- **Bold**: interface labels exactly as shown, and terms being defined. Not for emphasis in running text.
- Menu paths: **New > Animation > Blend Space**.
- `Code font`: file names, extensions, paths, commands, types, functions, settings keys, default names such as `Param1`, and typed values.
- Link text says where the link goes. Never "click here" or a bare URL.
- Alt text says what the image shows. Refer to things by name, not "the image above".

## User guides

- Teach one concrete example from start to finish and keep its names ("the robot").
- Speak of what the reader sees and does. Leave out source paths, crate names and internal types unless the reader must type them.
- Name the control by its label. Add its position ("on the left") only as extra help.
- Each important screenshot follows text that says what to do or look for. The reader must be able to finish without the pictures.

## Developer pages

- Write like a textbook chapter, not pasted notes. Explain the idea and the reason before the API.
  Before: "Caps: all generated data. Gate enforces." After: "Everything the engine generates has a declared limit. A test fails the build when a new file location does not declare one."
- Define engine-specific words ("sweep", "gate", "facade") even for programmers.
- A real past failure or measured cost is a good reason for a rule. Use only ones already recorded.
- Say what a piece of code does before naming where it lives. Keep paths and symbols exact, and do not add line numbers.
- Explain each code block in prose: when you would write it, and what matters in it.
- Tables hold lookup facts. Cells may be short phrases. Reasoning goes in paragraphs.
- State requirements firmly: "must" for a rule, "can" for a choice, "may" for something that is only possible.
- "We" is not used. Write "Pulsar", "the engine", "the plugin" or "you".

## Performance and scale claims

A number about speed or size means nothing without the machine and the settings behind it. Every such number that the public can read, in documentation, release notes or a demonstration, states:

- the graphics card and processor, or for a server the processor and its number of cores;
- the resolution and graphics settings, for anything that draws;
- the build (debug or release) and the date of the measurement.

If you do not know one of these, leave the number out.

## What a rewrite must never change

A rewrite changes how a page says things, not what it says.

- Facts, numbers, defaults, limits, units and the strength of a rule ("must" stays "must").
- Code blocks, identifiers, commands, paths and typed values, character for character.
- Frontmatter keys and values, except `description` and `lastUpdated`. Do not add or remove other keys.
- Headings, because other pages link to their anchors.
- Image paths, link targets and third-party licence credits.
- Known limits, warnings and statements that something is planned or untested. Keep each one. Never turn a plan into a feature.
- The kind of page. A plan stays a plan and a measurement stays a measurement.

**Invent no behaviour.** An explanation of why is also a claim. Add one only if the page or the source code shows it. If you cannot confirm it, leave it out. If the page seems wrong or unclear, keep the fact and report it.

## Words to avoid

- "simply", "just", "easy", "obviously", "of course": they blame the reader who finds it hard.
- "powerful", "seamless", "robust", "blazing", "cutting-edge", "best-in-class": sales talk.
- "leverage", "utilise" (write "use"), "in order to" (write "to"), "please", "note that".
- "currently", "new", "soon", "will be supported": they go out of date or promise.
- Names of other game engines, and their trademarked feature names, such as "Unreal" or "Nanite". Describe the technique instead. If a page already has one, remove the name without losing the fact, and report it. Third-party licence credits are the exception and stay.

## Known limits

End a page that has limits with `## Known limits` (keep an existing heading as it is). Each bullet is a full sentence that says what does not work, was not covered or was not tried. Do not apologise or promise a fix.

## Checklist

1. Does the first paragraph say what this is and what the page does?
2. Is every term explained before or where it is first used?
3. Does each step or rule have a reason or consequence, where it is not obvious?
4. Are sentences full, active, present tense and mostly under 25 words?
5. Is the reader "you", with no "we" or contractions?
6. Can the page be followed with the pictures and code blocks explained by text?
7. Are all facts, code, headings, links, images, frontmatter keys and limits intact?
8. Is every new claim backed by the page or the source?
9. No banned words or other engines' names?
10. Are `description` and `lastUpdated` accurate?
11. Does every performance or scale number state its measured configuration?

## Sources consulted

The rules above are in our own words. Where a guide differs from the model page (contractions, American spelling, serial comma, very terse style), the model page wins.

- Google developer documentation style guide: https://developers.google.com/style/highlights
- Microsoft Writing Style Guide: https://learn.microsoft.com/en-us/style-guide/top-10-tips-style-voice
- GitLab documentation style guide: https://docs.gitlab.com/development/documentation/styleguide/
- Red Hat supplementary style guide: https://redhat-documentation.github.io/supplementary-style-guide/
- Digital.gov plain language principles: https://digital.gov/guides/plain-language/principles
