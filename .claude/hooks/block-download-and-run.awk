# Stops an AI agent's shell command that downloads code and runs it unread, or hides what it does.
#
# Reads a PreToolUse hook's JSON on stdin (Claude Code and Codex send the same shape). When it finds such a command it
# prints why and exits 0; otherwise it exits 1, and awk's own failures exit 2. check.sh turns that into the hook's
# answer. Plain awk, because it is on Linux and macOS and comes with Git for Windows, so nothing has to be installed.
#
# Source: plugins/agent-guard in the Far-Beyond-Pulsar/.github repository. Pulsar-Native keeps a copy in
# .claude/hooks/. Change it at the source, with a case in tests/agent-guard/cases.txt, then copy it.
#
# This is a net for known shapes, not a wall: README.md, "What it cannot catch".

function block(why) {
    print why
    exit 0
}

# The value of the first "command" key, unescaped. A quote inside a JSON string is always escaped, so text that
# only mentions "command" cannot match.
function command_of(json,    i, out, hex, n) {
    if (!match(json, /"command"[ \t\n]*:[ \t\n]*"/)) return ""
    json = substr(json, RSTART + RLENGTH)
    gsub(/\\\\/, "\001", json)
    gsub(/\\"/, "\002", json)
    i = index(json, "\"")
    if (i) json = substr(json, 1, i - 1)
    gsub(/\\r/, "", json); gsub(/\\n/, "\n", json); gsub(/\\t/, " ", json); gsub(/\\\//, "/", json)
    out = ""
    while (match(json, /\\u[0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F]/)) {
        hex = tolower(substr(json, RSTART + 2, 4))
        n = (index(HEX, substr(hex, 3, 1)) - 1) * 16 + index(HEX, substr(hex, 4, 1)) - 1
        out = out substr(json, 1, RSTART - 1) (hex ~ /^00[2-7]/ ? sprintf("%c", n) : " ")
        json = substr(json, RSTART + 6)
    }
    json = out json
    gsub(/\001/, "\\", json); gsub(/\002/, "\"", json)
    return json
}

# A here-document is text when it only fills a file or a message, or is a program that starts no other. It stays in
# when a shell reads it, or when the rest of the command runs what it fills.
function without_heredocs(text,    lines, n, i, end, out, opener, body, later, j, count) {
    if (text !~ /<<-?[ ]*['"\\]?[a-z_]/) return text
    n = split(text, lines, "\n"); out = ""
    for (i = 1; i <= n; i++) {
        out = out lines[i] "\n"
        if (!match(lines[i], /<<-?[ ]*['"\\]?[a-z_][a-z0-9_]*/)) continue
        if (++count > MANY) return text
        opener = lines[i]
        end = substr(opener, RSTART, RLENGTH); sub(/^<<-?[ ]*['"\\]?/, "", end)
        body = ""
        for (i++; i <= n; i++) {
            sub(/^\t+/, "", lines[i])
            if (lines[i] == end) break
            body = body lines[i] "\n"
        }
        later = "\n"
        for (j = i + 1; j <= n; j++) later = later lines[j] "\n"
        if (opener ~ (START "(" WRAP ")*(" SHELL "|eval|source|[.]|" EXPR ")" STOP) ||
            opener ~ (START "(" WRAP ")*(" OTHER ")" STOP) && body ~ /(system|popen|subprocess|exec[a-z_]*|spawn[a-z_]*|eval) *[(.]/ ||
            opener ~ /[$][(]|(^|[^a-z])read / && later ~ (START "(" WRAP ")*(eval|" EXPR "|" SHELL " *(-[a-z]*c|<<<))" STOP) ||
            later ~ GROUP_INTO_SHELL || runs_a_name_from(plain(opener), plain(later))) out = out body
    }
    return out
}

# What is only printed is text, unless a shell reads it or the command runs the file it goes to.
function without_echoes(text,    out, part, rest, statement, later, start, count) {
    out = ""
    while (match(text, START "(echo|printf|write-output|write-host)( +[^;&|\"'\n]*(\"[^\"$`]*\"|'[^']*'))+")) {
        if (++count > MANY) break
        start = RSTART; part = substr(text, start, RLENGTH); rest = substr(text, start + RLENGTH)
        statement = rest; later = ""
        if (match(rest, /[;\n]|&&/)) { statement = substr(rest, 1, RSTART - 1); later = substr(rest, RSTART) }
        if (part !~ /^[(]/ && statement !~ INTO_SHELL && rest !~ GROUP_INTO_SHELL && !runs_a_name_from(plain(statement), plain(later)))
            gsub(/"[^"]*"|'[^']*'/, "TEXT", part)
        out = out substr(text, 1, start - 1) part
        text = rest
    }
    return out text
}

# What a search or an edit looks for, and what a commit or a GitHub call says, is text too.
function without_messages(text,    out, part) {
    out = ""
    while (match(text, START "(e?grep|rg|sed|findstr|select-string|sls|git +(grep|log|commit)|gh +[a-z]+)( +[^;&|\"'\n]*(\"[^\"$`]*\"|'[^']*'))+")) {
        part = substr(text, RSTART, RLENGTH)
        gsub(/"[^"]*"|'[^']*'/, "TEXT", part)
        out = out substr(text, 1, RSTART - 1) part
        text = substr(text, RSTART + RLENGTH)
    }
    return out text
}

# Paths with forward slashes and no quotes.
function plain(text) {
    gsub(/\\/, "/", text); gsub(/["']/, "", text)
    return text
}

# Whether the rest of a command runs a file that this part of it names. Both are plain().
function runs_a_name_from(part, later,    words, n, i, name, run, direct) {
    n = split(part, words, /[ ,()=<>]+/)
    for (i = 1; i <= n; i++) {
        name = words[i]
        if (name ~ /^-/) continue
        sub(/[?#].*$/, "", name); sub(/^.*\//, "", name)
        if (length(name) < 2 || name !~ /[a-z]/) continue
        gsub(/[^a-z0-9_-]/, ".", name)
        run = START "(" WRAP ")*(" SHELL "|" OTHER "|source|[.]|&|call|start|start-process|saps|invoke-item|ii|rundll32|regsvr32|msiexec)"
        run = run "( +[-/][a-z]+( +(bypass|unrestricted|remotesigned|hidden))?)* *([^ ;|&\n]*/)?" name "([ ;|&)\n]|$)"
        direct = START "(" WRAP ")*[^ ;|&\n=]*/" name "([ ;|&)\n]|$)"
        if (later ~ run || later ~ direct) return 1
    }
    return 0
}

# A file (or a variable) fetched and then run in the same command.
function runs_what_it_fetched(text,    rest, segment, later) {
    rest = plain(text)
    while (match(rest, WORD "(" FETCH ")" STOP)) {
        rest = substr(rest, RSTART + RLENGTH - 1)
        segment = rest; later = ""
        if (match(rest, /[;\n|]|&&/)) { segment = substr(rest, 1, RSTART - 1); later = substr(rest, RSTART) }
        if (segment ~ /:\/\/(localhost|127[.]0[.]0[.]1)/) continue
        if (runs_a_name_from(segment, later)) return 1
    }
    return 0
}

# A variable filled from the network and then run.
function runs_a_fetched_variable(text,    name) {
    while (match(text, "[a-z_][a-z0-9_]*=[$][(] *(" WRAP ")*(" FETCH ")" STOP)) {
        name = substr(text, RSTART, RLENGTH); sub(/=.*/, "", name)
        text = substr(text, RSTART + RLENGTH)
        if (text ~ ("(eval|-c|<<<) *[$][{]?" name STOP)) return 1
    }
    return 0
}

BEGIN {
    HEX = "0123456789abcdef"
    WORD = "(^|[^a-z0-9_.-])"                        # a name starts here
    STOP = "([^a-z0-9_-]|$)"                         # and ends here
    START = "(^|[;&|({\n]) *"                        # a command starts here
    LAST = " *([;&|)}\n]|$)"                          # and has no more arguments
    WRAP = "(sudo|env|exec|command|nohup|time|builtin)( +-[a-z-]+)* +|[a-z_][a-z0-9_]*=[^ ;|&\n]* +"
    SHELL = "([^ ;|&()\n]*/)?(ba|z|da|k|a|fi)?sh([.]exe)?"
    OTHER = "([^ ;|&()\n]*/)?(python[0-9.]*|py|perl|ruby|node|php|pwsh|powershell|cmd)([.]exe)?"
    FETCH = "(curl|wget|aria2c)([.]exe)?|iwr|irm|invoke-webrequest|invoke-restmethod|start-bitstransfer|[^ ;|\n]*[.]download(file|string|data)"
    DECODE = "base64 +(-[a-z]*d[a-z]*|--decode)|openssl +(base64|enc)[^|\n]* -d|xxd +-r|uudecode"
    EXPR = "(iex|invoke-expression|invokescript|\\[scriptblock\\]::create|\\[(system[.])?reflection[.]assembly\\]::load[a-z]*)"
    HIDDEN = "(\\[char(\\[\\])?\\]|-join|frombase64string|-bxor|[{][0-9][}][{][0-9][}]|gzipstream|deflatestream)"
    INTO_SHELL = "[|]&? *(" WRAP ")*((" SHELL "|" OTHER ")( +-[a-z]*)*" LAST "|" SHELL "( +-[a-z]+)* +-[a-z]*s" STOP "|(" EXPR "|xargs|parallel)" STOP ")"
    GROUP_INTO_SHELL = "[})][\"']? *" INTO_SHELL      # { ...; } | sh
    MANY = 50                                        # telling text apart takes time, and a late answer blocks nothing
    B64 = "[a-z0-9+/=]"; B64 = B64 B64 B64 B64; B64 = B64 B64 B64 B64
}

{ input = input $0 "\n" }

END {
    text = tolower(command_of(input))
    if (text == "") exit 1

    # Typographic quotes and dashes work as plain ones in PowerShell.
    gsub(/\342\200[\230\231\232\233]/, "'", text); gsub(/\342\200[\234\235\236]/, "\"", text)
    gsub(/\342\200[\223\224\225]/, "-", text)
    gsub(/[\\`]\n/, " ", text)                       # a line that goes on
    gsub(/\|[ \n]+/, "| ", text)
    text = without_echoes(without_messages(without_heredocs(text)))
    gsub(/` *(curl|wget)/, "$(&", text); gsub(/[$][(]` */, "$(", text)
    gsub(/[`^]/, "", text)
    gsub(/["'] *[+] *["']/, "", text)                # 'i'+'ex'
    gsub(/; *[}]/, "}", text)

    if (runs_what_it_fetched(text)) block("it downloads a file and runs it in the same command")

    # What is left of i"e"x and c\url.
    gsub(/["'\\]/, "", text)

    if (text ~ (WORD "(" FETCH ")" STOP "[^;\n]*[|]&? *(" WRAP ")*(" SHELL STOP "|" OTHER "( +-[a-z]*)*" LAST ")"))
        block("it pipes a download into a shell")
    if (text ~ (WORD "(" DECODE ")" STOP "[^;\n]*[|]&? *(" WRAP ")*(" SHELL STOP "|" OTHER "( +-[a-z]*)*" LAST ")"))
        block("it decodes hidden text into a shell")
    if (text ~ (START "(" WRAP ")*(eval|source|[.]|" SHELL "|" OTHER ")( +-[a-z]+)* *(<<<|<)? *[<$][(] *(" WRAP ")*(" FETCH ")" STOP))
        block("it runs the output of a download")
    if (text ~ (START "(" WRAP ")*(eval|" SHELL " +-[a-z]*c) *[$][(][^)]*(" DECODE ")"))
        block("it runs decoded hidden text")
    if (runs_a_fetched_variable(text)) block("it runs the output of a download")

    if (text ~ (WORD EXPR STOP) && text ~ (WORD "(" FETCH ")" STOP "|(https?|ftp):|webclient|httpclient|webrequest|xmlhttp|frombase64string"))
        block("it downloads or unpacks text and runs it as PowerShell")
    if (text ~ (WORD EXPR STOP) && text ~ HIDDEN || text ~ ("[&.] *[(][^;\n]*" HIDDEN) || text ~ /(^|[;|({=\n] *)[&.] *[(] *[$][a-z0-9_]+ *[+]/)
        block("it builds the name or text of a command from pieces and runs it")
    if (text ~ (WORD "(" FETCH ")( +-[a-z]+)* *[(][^)]*(" HIDDEN "| -f )"))
        block("it builds the address of a download from pieces")
    if (text ~ ("(powershell|pwsh)([.]exe)?[^;|\n]* [-/]e(c|n[a-z]*)? +([$]|" B64 ")"))
        block("it runs an encoded PowerShell command")

    if (text ~ (WORD "mshta([.]exe)? +[^ ]") || text ~ (WORD "certutil([.]exe)?[^;|\n]*[-/]urlcache") || text ~ (WORD "bitsadmin([.]exe)?[^;|\n]*/transfer") ||
        text ~ (WORD "(regsvr32|rundll32|msiexec|wmic|cscript|wscript)([.]exe)?[^;|\n]*(https?:|javascript:|scrobj)"))
        block("it uses a Windows tool that attackers use to download and run code")
    if (text ~ /\/dev\/(tcp|udp)\//) block("it connects a shell to the network")
    exit 1
}
