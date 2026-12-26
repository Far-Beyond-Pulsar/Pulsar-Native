// Decides whether a piece of text asks its reader to download something and run it.
// It only ever matches strings: nothing here runs, fetches or resolves what the text holds.

const MAX_LENGTH = 200_000; // GitHub's own limit for a comment is 65,536 characters

const MAX_DOWNLOADS = 100;
const OUR_REPOSITORIES = "github.com/far-beyond-pulsar/"; // naming our own scripts is not an attack
const RUNNABLE = /\.(?:sh|bash|ps1|psm1|bat|cmd|exe|msi|vbs|js|mjs|py|run|appimage|command|jar|scr)$/;

const INVISIBLE = /[\u00ad\u034f\u061c\u180e\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff\u{e0000}-\u{e007f}]/gu;
const ENTITIES = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " ", grave: "`", lpar: "(", rpar: ")" };

const character = (code) => (code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : " ");

// The official Rust installer, which people do mention in bug reports. The options are listed one by one
// because others (`--proxy`, `-k`) would change what is downloaded.
const RUSTUP =
  /\bcurl\s+(?:(?:--proto\s+['"]?=https['"]?|--tlsv1\.[23]|-[sSfL]+)\s+)*https:\/\/sh\.rustup\.rs\/?(?:\s+-[sSfL]+)*\s*\|\s*(?:ba)?sh(?![\w./-])/g;

const SHELL = String.raw`(?:ba|z|da|k|fi|c|tc)?sh`;
const POWERSHELL = String.raw`(?:powershell|pwsh)(?:\.exe)?`;
const INTERPRETER = String.raw`(?:${SHELL}|python[\d.]*(?!\s+-m\s+json)|node|deno|bun|perl|ruby|php|${POWERSHELL}|cmd(?:\.exe)?)`;
const SUDO = String.raw`(?:(?:sudo|env|nohup|exec|command)\s+(?:-\S+\s+)*)*`;
const DOWNLOADER = String.raw`(?:curl|wget|aria2c)(?:\.exe)?`;

const PS_FETCH = new RegExp(
  String.raw`\b(?:irm|iwr|invoke-restmethod|invoke-webrequest|start-bitstransfer|downloadstring|downloadfile|downloaddata|openread|webclient|httpclient|xmlhttp|winhttprequest|${DOWNLOADER})\b`,
);
const PS_RUN = new RegExp(
  [
    String.raw`\b(?:iex|invoke-expression|invoke-command|invokescript|start-process|saps|invoke-item)\b`,
    String.raw`\[(?:system\.management\.automation\.)?scriptblock\]::create`,
    String.raw`\[(?:system\.)?reflection\.assembly\]::load`,
    String.raw`\|\s*${POWERSHELL}(?![\w.-])`,
    String.raw`(?:^|[;&|{(\s])&\s*["']?\$`,
    String.raw`(?:^|[\n;|{(])\s*\.\s*["']?\$`,
  ].join("|"),
);

const RULES = [
  ["downloads a script and runs it in PowerShell", (text) => PS_FETCH.test(text) && PS_RUN.test(text)],
  [
    "runs an encoded PowerShell command",
    new RegExp(String.raw`\b${POWERSHELL}\b[^\n]*\s[-/]e[a-z]*\s+["']?[a-z0-9+/=]{16,}`),
  ],
  [
    "runs a PowerShell command built from pieces",
    /(?:^|[\s;|{(])[&.]\s*\(\s*(?:gcm|get-command|gal|get-alias|\$env:|\$pshome|\$shellid|["'][^\n]*?["']\s*(?:-f\b|-join|-replace|\[)|\([^\n]*?\)\s*-join)/,
  ],
  [
    "decodes hidden text and runs it",
    (text) => /frombase64string/.test(text) && PS_RUN.test(text),
  ],
  [
    "pipes a download into a program that runs it",
    new RegExp(String.raw`\b${DOWNLOADER}\b[^\n]*\|\s*${SUDO}(?:\/\S*\/)?${INTERPRETER}(?![\w.\/-])`),
  ],
  [
    "decodes hidden text and runs it",
    new RegExp(String.raw`\b(?:base64|base32|xxd|openssl)\b[^\n]*\|\s*${SUDO}(?:\/\S*\/)?${INTERPRETER}(?![\w.\/-])`),
  ],
  [
    "runs the output of a download",
    new RegExp(
      String.raw`(?:\b${INTERPRETER}\s+-\w*[ce]\w*|\beval|\bsource|\b${SHELL}|(?:^|[\s;&|])\.)\s*["']?\s*(?:\$\(|<\(|\x60)\s*(?:${SUDO})${DOWNLOADER}\b`,
      "m",
    ),
  ],
  [
    "makes a Windows tool run something from the internet",
    new RegExp(
      [
        String.raw`\bmshta(?:\.exe)?\s+["']?(?:https?:|\\\\|javascript:|vbscript:)`,
        String.raw`\bcertutil(?:\.exe)?\b[^\n]*[-/](?:urlcache|verifyctl|decode)\b`,
        String.raw`\bbitsadmin(?:\.exe)?\b[^\n]*/(?:transfer|addfile)\b`,
        String.raw`\bregsvr32(?:\.exe)?\b[^\n]*/i:\s*["']?https?:`,
        String.raw`\brundll32(?:\.exe)?\b[^\n]*(?:https?:|javascript:|\\\\[\w.-]+\\)`,
        String.raw`\bmsiexec(?:\.exe)?\b[^\n]*https?:`,
        String.raw`\bwmic(?:\.exe)?\b[^\n]*/format:\s*["']?https?:`,
      ].join("|"),
    ),
  ],
  [
    "downloads code and runs it from a one-line script",
    (text) => {
      const oneLiner = /\b(?:python[\d.]*|py|node|deno|bun|perl|ruby|php)(?:\.exe)?\s+(?:-\w*[cer]|--eval|eval)\s([^]*)/.exec(text);
      return (
        oneLiner !== null &&
        /https?:|urlopen|urllib|requests\.|fetch\(|socket|b64decode|base64/.test(oneLiner[1]) &&
        /\b(?:exec|eval|system|popen|spawn|execsync|subprocess|child_process|instance_eval)\b/.test(oneLiner[1])
      );
    },
  ],
  [
    "installs a package from an arbitrary address",
    /\b(?:npx|bunx|npm\s+(?:i|install|exec)|pnpm\s+(?:add|dlx)|yarn\s+(?:add|dlx)|pip[\d.]*\s+install|uvx?|pipx\s+(?:run|install))\b[^\n]*\s["']?(?:git\+)?https?:\/\//,
  ],
  ["downloads a file and then runs it", runsDownloadedFile],
  [
    "links to a password-protected download",
    (text) =>
      /https?:\/\/[^\s)>\]"']+\.(?:zip|rar|7z|exe|msi|iso|img|scr)\b/.test(text) &&
      /\b(?:password|passwd|pwd|passcode|pass)\b\s*(?:is|for|to|[:=\-`*"'])/.test(text),
  ],
];

const escapeRegExp = (text) => text.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&");

function runsDownloadedFile(text) {
  const names = new Set();
  const downloads = new RegExp(
    String.raw`\b(?:${DOWNLOADER}|iwr|irm|invoke-webrequest|invoke-restmethod|start-bitstransfer)\b([^\n]*)`,
    "g",
  );
  for (const [, rest] of text.matchAll(downloads)) {
    const command = rest.split(/&&|;|\|\|/)[0];
    for (const [, target] of command.matchAll(/(?:\s-o\s*|\s--output[ =]|\s--output-document[ =]|\s-outfile\s+|\s-destination\s+|>\s*)["']?([^\s"';&|]+)/g)) {
      names.add(target.split(/[\\/]/).pop());
    }
    for (const [, path] of command.matchAll(/https?:\/\/[^\s"'/]+\/([^\s"'?#;&|)]*)/g)) {
      names.add(path.split("/").pop());
    }
  }
  for (const [, path] of text.matchAll(/https?:\/\/([^\s"'?#;&|)>\]]+)/g)) {
    const name = path.split("/").pop();
    if (!path.startsWith(OUR_REPOSITORIES) && path.includes("/") && RUNNABLE.test(name)) names.add(name);
  }
  names.delete("");
  // Each name costs a scan of the whole text, so a flood of them would stall the check.
  if (names.size > MAX_DOWNLOADS) return true;
  return [...names].some((name) => {
    const path = String.raw`["']?(?:[^\s"';&|]*[\\/])?${escapeRegExp(name)}(?![\w-])`;
    return new RegExp(
      String.raw`(?:\bchmod\s+\S+\s+|\b${INTERPRETER}\s+(?:[-/]\S+\s+)*|\b(?:start|start-process|saps|invoke-item|ii|call|open|source|sudo|msiexec|dpkg|rundll32)\s+(?:[-/]\w+\s+)*|(?:^|[\n;&|]\s*)(?:[$>]\s+)?(?:[&.]\s+)?(?=["']?(?:\.|~|/|\\|%|\$|[a-z]:)))${path}`,
    ).test(text);
  });
}

/** Undoes the ways of writing a command that change how it looks and not what it does. */
function normalize(input) {
  return input
    .slice(0, MAX_LENGTH)
    .replace(/&#x([0-9a-f]{1,6});?/gi, (_, hex) => character(parseInt(hex, 16)))
    .replace(/&#(\d{1,7});?/g, (_, decimal) => character(Number(decimal)))
    .replace(/&([a-z]+);/gi, (whole, name) => ENTITIES[name.toLowerCase()] ?? whole)
    .normalize("NFKC")
    .replace(INVISIBLE, "")
    .replace(/[\u2018\u2019\u201a\u201b]/g, "'")
    .replace(/[\u201c-\u201f]/g, '"')
    .replace(/[\u2010-\u2015\u2212]/g, "-")
    .replace(/\r\n?/g, "\n")
    .replace(/[^\S\n]+/g, " ")
    .toLowerCase()
    .replace(/ ?[\\`^]\n ?/g, " ") // a line continued on the next one
    .replace(RUSTUP, " ");
}

/** The same text with split-up words put back together: `i`+`ex`, 'i'+'ex', i`ex, p^owershell, cu''rl. */
function rejoin(text) {
  return text
    .replace(/\[char\]\s*\(?\s*(0x[0-9a-f]{1,6}|\d{1,7})\s*\)?/g, (_, code) => `'${character(Number(code)).toLowerCase()}'`)
    .replace(/(["'])\s*\+\s*(["'])/g, "")
    .replace(/(?<=\w)(?:[`^\\]|''|"")(?=\w)/g, "")
    .replace(/(?<=\w)["'](?=\w)|(?<=[(&|;\s])["'](\w[\w-]*)["'](?=[\s)])/g, (whole, word) => word ?? "");
}

/** Why the text looks like a download-and-run command, or null when it does not. */
export function findDownloadAndRun(input) {
  const text = normalize(String(input ?? ""));
  const variants = [text, rejoin(text)];
  for (const [reason, rule] of RULES) {
    const matches = typeof rule === "function" ? rule : (variant) => rule.test(variant);
    if (variants.some(matches)) return reason;
  }
  return null;
}
