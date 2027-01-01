#include "tree_sitter/parser.h"

#include <string.h>
#include <wctype.h>

enum TokenType {
    SEMI,
    CLASS_MEMBER_SEMI,
    BLOCK_COMMENT,
    NOT_IS,
    IN,
    Q_DOT,
    MULTILINE_STRING_CONTENT,
    MULTILINE_STRING_END,
    DOLLAR_MULTILINE_STRING_CONTENT,
    CONSTRUCTOR,
    GET,
    SET,
    DOLLAR,
};

// Soft keywords that decide whether a newline before them ends the statement; same order as `KEYWORDS`.
enum Keyword {
    KW_ELSE,
    KW_IN,
    KW_INSTANCEOF,
    KW_GET,
    KW_SET,
    KW_CONSTRUCTOR,
    KW_BY,
    KW_AS,
    KW_WHERE,
    KW_NONE,
};

#define MAX_WORD_SIZE 16
#define MAX_WORDS 16

static const char KEYWORDS[MAX_WORDS][MAX_WORD_SIZE] = {
    "else", "in", "instanceof", "get", "set", "constructor", "by", "as", "where",
};

static const char MODIFIERS[MAX_WORDS][MAX_WORD_SIZE] = {
    "public",   "private", "protected", "internal",    "abstract", "final",   "open",   "override",
    "lateinit", "vararg",  "noinline",  "crossinline", "external", "suspend", "inline", "actual",
};

static inline void advance(TSLexer *lexer) { lexer->advance(lexer, false); }

static inline void skip(TSLexer *lexer) { lexer->advance(lexer, true); }

// `lookahead` is 0 both at the end of the input and at a NUL character, so only this tells them apart.
static inline bool eof(const TSLexer *lexer) { return lexer->eof(lexer); }

static inline void skip_whitespace(TSLexer *lexer) {
    while (iswspace(lexer->lookahead)) {
        skip(lexer);
    }
}

static bool scan_word(TSLexer *lexer, const char *const word) {
    for (uint8_t i = 0; word[i] != '\0'; i++) {
        if (lexer->lookahead != word[i]) {
            return false;
        }
        skip(lexer);
    }
    return true;
}

static bool scan_words(TSLexer *lexer, const char words[MAX_WORDS][MAX_WORD_SIZE], char scanned_word[MAX_WORD_SIZE],
                       uint8_t *index) {
    if (!scanned_word[0]) {
        for (uint8_t i = 0; i < MAX_WORD_SIZE - 1; i++) {
            // `in1` and `by_name` are names.
            if (!(i == 0 ? iswalpha(lexer->lookahead) : iswalnum(lexer->lookahead) || lexer->lookahead == '_')) {
                if (i == 0) {
                    return false;
                }
                break;
            }
            scanned_word[i] = (char)lexer->lookahead;
            skip(lexer);
        }
    }

    for (uint8_t i = 0; i < MAX_WORDS; i++) {
        if (strncmp(scanned_word, words[i], MAX_WORD_SIZE) == 0) {
            if (index != NULL) {
                *index = i;
            }
            return true;
        }
    }

    return false;
}

// Behind `get` or `set` at the start of a line where an accessor may stand: whether it is a name and a new statement.
static bool is_no_accessor(TSLexer *lexer, bool getter) {
    while (lexer->lookahead == ' ' || lexer->lookahead == '\t') {
        skip(lexer);
    }
    if (lexer->lookahead != '(') {
        // `private set` ends its line.
        return !eof(lexer) && !iswspace(lexer->lookahead) && lexer->lookahead != '}' && lexer->lookahead != ';' &&
               lexer->lookahead != '/';
    }
    skip(lexer);
    skip_whitespace(lexer);
    if (getter) {
        return lexer->lookahead != ')';
    }
    if (!iswalpha(lexer->lookahead) && lexer->lookahead != '_' && lexer->lookahead != '`' && lexer->lookahead != '@') {
        return true;
    }
    while (lexer->lookahead != ')' && !eof(lexer)) {
        if (lexer->lookahead == ',' || lexer->lookahead == '.') {
            return true;
        }
        skip(lexer);
    }
    skip(lexer);
    while (iswspace(lexer->lookahead)) {
        if (lexer->lookahead == '\n') {
            return true;
        }
        skip(lexer);
    }
    return false;
}

// Skips `@a.b.C(…)` with the space behind it. False when it does not end.
static bool skip_annotation(TSLexer *lexer) {
    skip(lexer);
    while (iswalnum(lexer->lookahead) || lexer->lookahead == '_' || lexer->lookahead == '.' ||
           lexer->lookahead == ':') {
        skip(lexer);
    }
    unsigned depth = 0;
    while (lexer->lookahead == '(' || lexer->lookahead == '[' || depth > 0) {
        if (eof(lexer)) {
            return false;
        }
        if (lexer->lookahead == '"') {
            skip(lexer);
            while (!eof(lexer) && lexer->lookahead != '"' && lexer->lookahead != '\n') {
                if (lexer->lookahead == '\\') {
                    skip(lexer);
                }
                skip(lexer);
            }
        } else if (lexer->lookahead == '(' || lexer->lookahead == '[') {
            depth++;
        } else if (lexer->lookahead == ')' || lexer->lookahead == ']') {
            depth--;
        }
        skip(lexer);
    }
    skip_whitespace(lexer);
    return true;
}

void *tree_sitter_kotlin_external_scanner_create() { return NULL; }

void tree_sitter_kotlin_external_scanner_destroy(void *payload) {}

unsigned tree_sitter_kotlin_external_scanner_serialize(void *payload, char *buffer) { return 0; }

void tree_sitter_kotlin_external_scanner_deserialize(void *payload, const char *buffer, unsigned length) {}

bool tree_sitter_kotlin_external_scanner_scan(void *payload, TSLexer *lexer, const bool *valid_symbols) {
    if (valid_symbols[MULTILINE_STRING_CONTENT] || valid_symbols[DOLLAR_MULTILINE_STRING_CONTENT]) {
        bool did_advance = false;
        // In `$$"""…"""` a single `$` is text.
        bool dollars = !valid_symbols[MULTILINE_STRING_CONTENT];
        lexer->result_symbol = dollars ? DOLLAR_MULTILINE_STRING_CONTENT : MULTILINE_STRING_CONTENT;
        while (!eof(lexer)) {
            switch (lexer->lookahead) {
                case '$':
                    lexer->mark_end(lexer);
                    advance(lexer);
                    if (dollars) {
                        if (lexer->lookahead != '$') {
                            did_advance = true;
                            break;
                        }
                        while (lexer->lookahead == '$') {
                            advance(lexer);
                        }
                    }
                    if (iswalpha(lexer->lookahead) || lexer->lookahead == '_' || lexer->lookahead == '`' ||
                        lexer->lookahead == '{') {
                        return did_advance;
                    }
                    did_advance = true;
                    break;
                case '"': {
                    // The last three quotes of a run end the string, those before them belong to it.
                    lexer->mark_end(lexer);
                    unsigned quotes = 0;
                    while (lexer->lookahead == '"') {
                        advance(lexer);
                        quotes++;
                    }
                    if (quotes >= 3) {
                        if (!did_advance) {
                            lexer->mark_end(lexer);
                            lexer->result_symbol = MULTILINE_STRING_END;
                        }
                        return true;
                    }
                    did_advance = true;
                    break;
                }
                default:
                    advance(lexer);
                    did_advance = true;
                    break;
            }
        }
    }

    if (valid_symbols[SEMI] || valid_symbols[CLASS_MEMBER_SEMI]) {
        lexer->result_symbol = valid_symbols[SEMI] ? SEMI : CLASS_MEMBER_SEMI;
        lexer->mark_end(lexer);
        bool saw_newline = false;
        for (;;) {
            if (eof(lexer)) {
                return true;
            }

            if (lexer->lookahead == ';') {
                advance(lexer);
                lexer->mark_end(lexer);
                return true;
            }

            if (!iswspace(lexer->lookahead)) {
                break;
            }

            if (lexer->lookahead == '\n') {
                skip(lexer);
                saw_newline = true;
                break;
            }

            if (lexer->lookahead == '\r') {
                skip(lexer);

                if (lexer->lookahead == '\n') {
                    skip(lexer);
                }

                saw_newline = true;
                break;
            }

            skip(lexer);
        }

        // Skip whitespace and comments
        skip_whitespace(lexer);
        if (lexer->lookahead == '/') {
            goto comment;
        }

        if (!saw_newline) {
            switch (lexer->lookahead) {
                case '!':
                    skip(lexer);
                    goto continue_not_is_from_semi;
                case '?':
                    if (valid_symbols[Q_DOT]) {
                        goto q_dot_from_semi;
                    }
                    return false;
                case 'i':
                    return scan_word(lexer, "import");
                default:
                    return false;
            }
        }

        char scanned_word[MAX_WORD_SIZE] = {0};
    _switch:
        switch (lexer->lookahead) {
            case ',':
            case '.':
            case '*':
            case '%':
            case '>':
            case '<':
            case '=':
            case '{':
            case '[':
            case '|':
            case '&':
                return false;
            // `::name` starts a statement.
            case ':':
                skip(lexer);
                return lexer->lookahead == ':';
            // Insert a semicolon before `--` and `++`, but not before binary `+` or `-`.
            // Insert before +/-{float}
            case '+':
                skip(lexer);
                if (lexer->lookahead == '+') {
                    return true;
                }
                return iswdigit(lexer->lookahead);
            case '-':
                skip(lexer);
                if (lexer->lookahead == '-') {
                    return true;
                }
                return iswdigit(lexer->lookahead);
            // Don't insert a semicolon before `!=`, but do insert one before a unary `!`.
            case '!':
                skip(lexer);
                if (lexer->lookahead == 'i' && valid_symbols[NOT_IS]) {
                    skip(lexer);
                    if (lexer->lookahead == 's') {
                        skip(lexer);
                        if (!iswalnum(lexer->lookahead)) {
                            return true;
                        }
                    }
                }
                return lexer->lookahead != '=';
            case '?':
                if (valid_symbols[Q_DOT]) {
                    goto q_dot_from_semi;
                }
                return true;
            case 'e':
            case 'i':
            case 'g':
            case 's':
            case 'p':
            case 'a':
            case 'f':
            case 'o':
            case 'l':
            case 'v':
            case 'n':
            case 'c':
            case 'b':
            case 'w':
                while (scan_words(lexer, MODIFIERS, scanned_word, NULL)) {
                    memset(scanned_word, 0, MAX_WORD_SIZE);
                    skip_whitespace(lexer);
                }

                uint8_t index = KW_NONE;
                bool res = scan_words(lexer, KEYWORDS, scanned_word, &index);

                // Where no primary constructor may stand it is a secondary one, a statement of its own. So is a use of a
                // variable of that name.
                if (index == KW_CONSTRUCTOR) {
                    skip_whitespace(lexer);
                    if (!valid_symbols[CONSTRUCTOR] || lexer->lookahead == '.' || lexer->lookahead == '=') {
                        return true;
                    }
                }
                // Ordinarily, we should not insert a semicolon if there is an `else` on the next line,
                // except for when it's a 'when entry', which has a `->` after the `else`.
                else if (index == KW_ELSE) {
                    skip_whitespace(lexer);
                    if (lexer->lookahead == '-') {
                        skip(lexer);
                        if (lexer->lookahead == '>') {
                            return true;
                        }
                    }
                }
                // `get("/") { }` behind `val a = 1` is a call, `get() = 1` an accessor.
                else if (index == KW_GET || index == KW_SET) {
                    return !valid_symbols[index == KW_GET ? GET : SET] || is_no_accessor(lexer, index == KW_GET);
                }
                // `by = "me"`, `where.add(…)`
                else if (index == KW_BY || index == KW_AS || index == KW_WHERE) {
                    skip_whitespace(lexer);
                    return lexer->lookahead == '=' || lexer->lookahead == '.';
                }
                // If `in` was found and this specific external keyword is valid,
                // return a semi since it's being used in a range test
                else if (index == KW_IN && valid_symbols[IN]) {
                    return true;
                }
                return !res;
            case ';':
                advance(lexer);
                lexer->mark_end(lexer);
                return true;
            case '@':
                // `@Inject constructor(…)` and `@Synchronized set(…)` go on with what is before them.
                if (valid_symbols[CONSTRUCTOR] || valid_symbols[GET] || valid_symbols[SET]) {
                    do {
                        memset(scanned_word, 0, MAX_WORD_SIZE);
                        while (lexer->lookahead == '@') {
                            if (!skip_annotation(lexer)) {
                                return true;
                            }
                        }
                        if (lexer->lookahead == '/') {
                            skip(lexer);
                            if (lexer->lookahead != '/') {
                                return true;
                            }
                            while (!eof(lexer) && lexer->lookahead != '\n') {
                                skip(lexer);
                            }
                            skip_whitespace(lexer);
                            scanned_word[0] = 0;
                            continue;
                        }
                        if (!scan_words(lexer, MODIFIERS, scanned_word, NULL)) {
                            break;
                        }
                        skip_whitespace(lexer);
                    } while (!eof(lexer));
                    if (strncmp(scanned_word, "constructor", MAX_WORD_SIZE) == 0) {
                        return !valid_symbols[CONSTRUCTOR];
                    }
                    bool getter = strncmp(scanned_word, "get", MAX_WORD_SIZE) == 0;
                    if (getter || strncmp(scanned_word, "set", MAX_WORD_SIZE) == 0) {
                        return !valid_symbols[getter ? GET : SET] || is_no_accessor(lexer, getter);
                    }
                }
                return true;

            default:
                return true;
        }
    }

    skip_whitespace(lexer);

    if (valid_symbols[NOT_IS]) {
        if (lexer->lookahead == '!') {
            advance(lexer);
        continue_not_is_from_semi:
            if (lexer->lookahead == 'i') {
                advance(lexer);
                if (lexer->lookahead == 's') {
                    advance(lexer);
                    lexer->result_symbol = NOT_IS;
                    lexer->mark_end(lexer);
                    return !iswalnum(lexer->lookahead);
                }
            }
        }
    }

    if (valid_symbols[IN]) {
        if (lexer->lookahead == 'i') {
            advance(lexer);
            if (lexer->lookahead == 'n') {
                advance(lexer);
                lexer->result_symbol = IN;
                lexer->mark_end(lexer);
                return !iswalnum(lexer->lookahead);
            }
        }
    }

q_dot_from_semi:
    if (valid_symbols[Q_DOT]) {
        skip_whitespace(lexer);
        if (lexer->lookahead == '?') {
            advance(lexer);
            skip_whitespace(lexer);
            if (lexer->lookahead == '.') {
                advance(lexer);
                lexer->result_symbol = Q_DOT;
                lexer->mark_end(lexer);
                return true;
            }
        }
    }

comment:
    if (valid_symbols[DOLLAR]) {
        return false;
    }

    if (lexer->lookahead == '/') {
        advance(lexer);
        if (lexer->lookahead != '*') {
            return false;
        }
        advance(lexer);

        bool after_star = false;
        unsigned nesting_depth = 1;
        while (!eof(lexer)) {
            switch (lexer->lookahead) {
                case '*':
                    advance(lexer);
                    after_star = true;
                    break;
                case '/':
                    if (after_star) {
                        advance(lexer);
                        after_star = false;
                        nesting_depth--;
                        if (nesting_depth == 0) {
                            lexer->result_symbol = BLOCK_COMMENT;
                            lexer->mark_end(lexer);
                            return true;
                        }
                    } else {
                        advance(lexer);
                        after_star = false;
                        if (lexer->lookahead == '*') {
                            nesting_depth++;
                            advance(lexer);
                        }
                    }
                    break;
                default:
                    advance(lexer);
                    after_star = false;
                    break;
            }
        }
    }

    return false;
}
