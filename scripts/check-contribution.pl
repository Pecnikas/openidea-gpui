#!/usr/bin/env perl
# Checks the rules of CONTRIBUTING.md that a script can check. Perl, because every Git install has it.
#
#   message <file>        a commit message (.githooks/commit-msg)
#   author                who the next commit is by (.githooks/pre-commit)
#   staged                the lines the next commit adds (.githooks/pre-commit)
#   push                  the commits being pushed, as Git names them on stdin (.githooks/pre-push)
#   pr <base> <head>      a pull request: its commits and added lines; PR_TITLE and PR_BODY (CI)
use strict;
use warnings;
use utf8;
use open qw(:std :encoding(UTF-8));

my @problems;
my $TYPES = 'feat|fix|perf|refactor|docs|test|ci|build|chore|style|bench|revert';

# Another script is two letters in a row: a single one is usually a symbol.
my $OTHER_SCRIPT = qr/[\p{Cyrillic}]{2,}|[\p{Han}\p{Hiragana}\p{Katakana}\p{Hangul}]{2,}/;

# Text that is not prose: translations, test data, word lists and vendored sources.
my $NOT_PROSE = qr{^(?:docs/zh/|vendor/|fixtures/|crates/ide-gpui/data/|crates/ide-spell/|.*/testdata/|.*/corpus/)};
my $TEXT_FILE = qr/\.(?:mdx?|ya?ml|sh|txt)$/;
my $COMMENT = qr{^\s*(?://|\#(?!\[)|/?\*+(?:\s|$)|--\s|<!--)};

# The upstream project, and the files that say where this one comes from.
my $UPSTREAM = qr{l0ng-ai/|openidea\.sh|cnb\.cool|\bai\.l0ng\.openidea\b};
my $ORIGIN_FILES = qr{^(?:README\.md|NOTICE|THIRD_PARTY_LICENSES\.md|CHANGELOG\.md|CONTRIBUTING\.md|AGENTS\.md|docs/|vendor/|scripts/check-contribution\.pl$)};

# Coding agents that commit under their own name unless they are told whose work it is.
my $AGENT = qr/^(?:noreply\@anthropic\.com|noreply\@openai\.com|cursoragent\@cursor\.com)$/i;

sub git {
    open my $out, '-|', 'git', '-c', 'core.quotePath=false', @_ or die "git: $!\n";
    my @lines = <$out>;
    close $out or die "git @_ failed\n";
    chomp @lines;
    return @lines;
}

# The prose of a text: without code and quoted strings, which may hold any script.
sub prose {
    my ($text) = @_;
    $text =~ s/^(```|~~~).*?^\1//msg;
    $text =~ s/`[^`\n]*`|"[^"\n]*"|“[^”\n]*”|(?<!\w)'[^'\n]*'(?!\w)//g;
    return $text;
}

sub check_english {
    my ($where, $text) = @_;
    return unless prose($text) =~ /($OTHER_SCRIPT)/;
    push @problems, "$where: write it in English (found \"$1\"). Put a sample of another script in `backticks`.";
}

sub check_subject {
    my ($where, $subject) = @_;
    return if $subject =~ /^(?:Merge |Revert "|Release \d|fixup! |squash! |amend! )/;
    return if $subject =~ /^(?:$TYPES)(?:\([^()]+\))?!?: \S/;
    push @problems, "$where: \"$subject\" is not a Conventional Commits title, such as \"fix(editor): keep the caret visible after folding\". Types: " . join(', ', split /\|/, $TYPES) . '.';
}

sub check_message {
    my ($where, $message) = @_;
    $message =~ s/^# -+ >8 -+.*//ms;
    $message =~ s/^#.*\n?//mg;
    my ($subject) = $message =~ /^\s*(.*\S)/;
    return unless defined $subject;
    check_subject($where, $subject);
    # Names of people stay as they write them.
    $message =~ s/^(?:co-authored-by|signed-off-by|reported-by|reviewed-by):.*$//mig;
    check_english($where, $message);
}

sub check_author {
    my ($where, $email) = @_;
    return unless $email =~ $AGENT;
    push @problems, "$where: the author is $email. A commit is by the person who answers for it, also when an agent wrote it: run `.githooks/setup.sh`, or set `git config author.name` and `git config author.email`. For commits already made: `git rebase <base> --exec 'git commit --amend --no-edit --reset-author'`.";
}

sub check_added_lines {
    my ($file, $line) = ('', 0);
    for (git('diff', '--unified=0', '--no-color', '--no-ext-diff', '--no-renames', @_)) {
        if (m{^\+\+\+ (?:b/(.*?)\t?$|/dev/null)}) { $file = $1 // ''; next }
        if (/^\@\@ -\S+ \+(\d+)/) { $line = $1; next }
        next unless $file ne '' && s/^\+//;
        my $where = "$file:" . $line++;
        if ($file !~ $ORIGIN_FILES && $_ =~ $UPSTREAM) {
            push @problems, "$where: refers to the project this one was forked from. Use this repository's own address.";
        }
        next if $file =~ $NOT_PROSE;
        check_english($where, $_) if $file =~ $TEXT_FILE || $_ =~ $COMMENT;
    }
}

sub check_commits {
    for (git('log', '--no-merges', '--format=%h%x09%ae', @_)) {
        my ($commit, $email) = split /\t/;
        check_author("commit $commit", $email);
        check_message("commit $commit", join "\n", git('log', '-1', '--format=%B', $commit));
    }
}

my $mode = shift @ARGV // '';
if ($mode eq 'message' && @ARGV == 1) {
    open my $in, '<', $ARGV[0] or die "$ARGV[0]: $!\n";
    local $/;
    check_message('commit message', <$in>);
} elsif ($mode eq 'author') {
    my ($ident) = git('var', 'GIT_AUTHOR_IDENT');
    check_author('commit', $1) if $ident =~ /<([^>]*)>/;
} elsif ($mode eq 'staged') {
    check_added_lines('--cached');
} elsif ($mode eq 'push') {
    while (<STDIN>) {
        my (undef, $local, undef, $remote) = split;
        next if $local =~ /^0+$/;
        # What the remote does not have yet. Its branch may be newer than the last fetch.
        my @known = '--remotes';
        push @known, $remote if $remote !~ /^0+$/ && system("git cat-file -e $remote 2>/dev/null") == 0;
        for (git('log', '--format=%h%x09%ae', $local, '--not', @known)) {
            my ($commit, $email) = split /\t/;
            check_author("commit $commit", $email);
        }
    }
} elsif ($mode eq 'pr' && @ARGV == 2) {
    my ($base, $head) = @ARGV;
    utf8::decode(my $title = $ENV{PR_TITLE} // '');
    utf8::decode(my $body = $ENV{PR_BODY} // '');
    check_subject('title', $title);
    check_english('title', $title);
    $body =~ s/\r//g;
    check_english('description', $body);
    check_commits("$base..$head");
    check_added_lines("$base...$head");
} else {
    die "usage: check-contribution.pl message <file> | author | staged | push | pr <base> <head>\n";
}

exit 0 unless @problems;
my $shown = @problems > 30 ? 30 : @problems;
print STDERR "These do not follow CONTRIBUTING.md:\n";
print STDERR "  - $_\n" for @problems[0 .. $shown - 1];
print STDERR '  … and ' . (@problems - $shown) . " more\n" if @problems > $shown;
exit 1;
