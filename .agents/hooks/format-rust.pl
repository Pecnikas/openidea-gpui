#!/usr/bin/env perl
# Formats the Rust files an agent has just edited. Claude Code and Codex run it after an edit, with the call as JSON
# on stdin. Formats each file alone: rustfmt given a path also rewrites the modules below it. Text that does not
# parse yet stays as it is, and nothing here can fail an edit. Perl, because every Git install has it.
use strict;
use warnings;

my $call = do { local $/; <STDIN> } // '';

sub unescape {
    my ($text) = @_;
    my %plain = (n => "\n", r => "\r", t => "\t", b => "\b", f => "\f");
    $text =~ s{\\(?:u([0-9a-fA-F]{4})|(.))}{defined $1 ? chr hex $1 : $plain{$2} // $2}ge;
    utf8::encode($text) if utf8::is_utf8($text);
    $text =~ tr{\\}{/} if $text =~ /^[A-Za-z]:\\/;
    return $text;
}

my $string = qr/"((?:[^"\\]|\\.)*)"/;
my ($folder) = $call =~ /"cwd"\s*:\s*$string/;
my @files;
if ($call =~ /"tool_name"\s*:\s*"apply_patch"/) {
    my ($patch) = $call =~ /"tool_input"\s*:\s*\{.*?"command"\s*:\s*$string/s;
    @files = unescape($patch // '') =~ /^\*\*\* (?:Add File|Update File|Move to): (.+?)\s*$/mg;
} elsif ($call =~ /"file_path"\s*:\s*$string/) {
    @files = unescape($1);
}

for my $file (@files) {
    next unless $file =~ /\.rs$/;
    $file = unescape($folder) . "/$file" if defined $folder && $file !~ m{^(?:/|[A-Za-z]:)};
    next if $file =~ m{/(?:vendor|fixtures|testdata|target)/} || !-f $file;

    # The checkout of the file, which in a worktree is not the folder the session started in.
    my $root = $file;
    1 while $root =~ s{/[^/]*$}{} && !-f "$root/rustfmt.toml";
    next unless -f "$root/rustfmt.toml" && -d "$root/crates/ide-gpui";

    open my $source, '<:raw', $file or next;
    my $before = do { local $/; <$source> } // '';
    open STDIN, '<', $file or next;
    open STDERR, '>', '/dev/null';
    my $pid = open my $output, '-|';
    next unless defined $pid;
    exec('rustfmt', '--edition', '2024', '--config-path', $root) || exit 1 if $pid == 0;
    binmode $output;
    my $after = do { local $/; <$output> } // '';
    next unless close($output) && length $after && $after ne $before;
    # A full disk must not cost the file.
    my $new = "$file.$$.tmp";
    my $mode = (stat $file)[2] & 07777;
    open my $target, '>:raw', $new or next;
    my $written = print {$target} $after;
    $written = close($target) && $written;
    unlink $new unless $written && chmod($mode, $new) && rename $new, $file;
}
