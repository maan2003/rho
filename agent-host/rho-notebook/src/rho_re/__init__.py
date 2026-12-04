r"""Python's `re` for notebook code, with RE2 doing the matching.

Every notebook in a worker runs in one interpreter, and the standard
library's backtracking engine holds the GIL while it matches. One
pathological pattern can take hours and stop every agent in the workset.
RE2 matches in time linear in the text and never backtracks.

A pattern is parsed by the standard library's own parser and written out as
RE2 syntax, so `re` syntax and flags keep their meaning. Results are the
standard library's, with these exceptions where RE2 cannot express Python's
rule. They are chosen so that a match never takes more than linear time:

- `\b` and `\B` count only ASCII letters, digits and `_` as word characters.
- IGNORECASE folds case by Unicode simple case folding, which differs from
  Python's on a few non-ASCII characters such as U+0130.
- In a repetition whose body can match the empty string, such as `(a*)*`
  or `(?:x?|y)*`, RE2 never repeats an empty iteration, so the match or a
  group in it can differ. The standard library is exponential on several
  of these patterns.
- A `$` outside MULTILINE, which also matches before a newline that ends
  the text, consumes that newline for the rest of the pattern: `$\n` or
  `$\Z` match differently there.

Character classes follow the Unicode version RE2 was built with.

Patterns RE2 has no construct for are compiled by the standard library and
keep its backtracking: lookaround, backreferences, conditionals, possessive
quantifiers and atomic groups, bytes patterns, and DEBUG.
"""
import functools
import operator
import re as _re
import sys
from re import _constants as _c, _parser
from re import (  # noqa: F401  re-exported
    A, ASCII, DEBUG, DOTALL, I, IGNORECASE, L, LOCALE, M, MULTILINE, NOFLAG,
    S, U, UNICODE, VERBOSE, X, Match, Pattern, PatternError, RegexFlag,
    Scanner, error, escape,
)

from re2 import _re2

__all__ = list(_re.__all__)

_ANCHOR = _re2.RE2.Anchor
_NULL = (-1, -1)
# RE2 refuses a counted repetition above this.
_MAX_COUNT = 1000
# Python's \s for str: the characters `str.isspace` accepts.
_UNICODE_SPACE = (r'\t\n\x{b}\f\r\x{1c}-\x{20}\x{85}\x{a0}\x{1680}'
                  r'\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}')
# Each category as the inside of an RE2 class, for Unicode and for ASCII
# patterns. Python's \w is `str.isalnum` or `_`, and \d is `str.isdecimal`.
_CATEGORIES = {
    _c.CATEGORY_DIGIT: (r'\p{Nd}', r'0-9'),
    _c.CATEGORY_NOT_DIGIT: (r'\P{Nd}', r'\D'),
    _c.CATEGORY_WORD: (r'\p{L}\p{N}_', r'0-9A-Za-z_'),
    _c.CATEGORY_NOT_WORD: (None, r'\W'),
    _c.CATEGORY_SPACE: (_UNICODE_SPACE, r'\t\n\x{b}\f\r '),
    _c.CATEGORY_NOT_SPACE: (None, r'[:^space:]'),
}
# A Unicode negated category RE2 can only write as a negated class.
_COMPLEMENTS = {
    _c.CATEGORY_NOT_WORD: _c.CATEGORY_WORD,
    _c.CATEGORY_NOT_SPACE: _c.CATEGORY_SPACE,
}
_MODIFIERS = ((_c.SRE_FLAG_IGNORECASE, 'i'), (_c.SRE_FLAG_MULTILINE, 'm'),
              (_c.SRE_FLAG_DOTALL, 's'))


# Stands for a `$` outside MULTILINE in an emitted pattern, which escapes
# every other control character.
_DOLLAR = '\x00'


class _Unsupported(Exception):
    """The pattern has a construct RE2 cannot express."""


def _literal(code):
    char = chr(code)
    return char if char.isascii() and char.isalnum() else '\\x{%x}' % code


def _modifiers(flags):
    return ''.join(letter for flag, letter in _MODIFIERS if flags & flag)


class _Translation:
    """A parsed standard-library pattern written as RE2 syntax."""

    def __init__(self, parsed):
        flags = parsed.state.flags
        # Groups in the order their closing parentheses come.
        self.closing = []
        # RE2's capturing groups in the order they open: Python's group
        # numbers, and None for the marker each `$` outside MULTILINE adds.
        self.order = []
        body = self.sequence(parsed, flags)
        modifiers = _modifiers(flags)
        body = f'(?{modifiers}){body}' if modifiers else body
        self.source = body.replace(_DOLLAR, r'(?:()\n\z|\z)')
        # For fullmatch, where a `$` before the final newline can never be
        # part of the match: the marker's branch never matches.
        self.full_source = body.replace(_DOLLAR, r'(?:()[^\x00-\x{10ffff}]|\z)')

    def sequence(self, items, flags):
        return ''.join(self.item(op, av, flags) for op, av in items)

    def item(self, op, av, flags):
        if op is _c.LITERAL:
            return _literal(av)
        if op is _c.NOT_LITERAL:
            return f'[^{_literal(av)}]'
        if op is _c.ANY:
            return '.'
        if op is _c.IN:
            return self.charset(av, flags)
        if op is _c.BRANCH:
            return '(?:' + '|'.join(self.sequence(alt, flags) for alt in av[1]) + ')'
        if op is _c.SUBPATTERN:
            group, add, remove, items = av
            if group is not None:
                self.order.append(group)
            body = self.sequence(items, (flags | add) & ~remove)
            added, removed = _modifiers(add), _modifiers(remove)
            if added or removed:
                body = f'(?{added}{"-" + removed if removed else ""}:{body})'
            if group is None:
                return body if added or removed else f'(?:{body})'
            self.closing.append(group)
            return f'({body})'
        if op is _c.MAX_REPEAT or op is _c.MIN_REPEAT:
            low, high, items = av
            if low > _MAX_COUNT or (high is not _c.MAXREPEAT and high > _MAX_COUNT):
                raise _Unsupported
            if high is _c.MAXREPEAT:
                count = {0: '*', 1: '+'}.get(low, f'{{{low},}}')
            elif (low, high) == (0, 1):
                count = '?'
            else:
                count = f'{{{low}}}' if low == high else f'{{{low},{high}}}'
            lazy = '?' if op is _c.MIN_REPEAT else ''
            return f'(?:{self.sequence(items, flags)}){count}{lazy}'
        if op is _c.AT:
            if av is _c.AT_BEGINNING:
                return '^'
            if av is _c.AT_BEGINNING_STRING:
                return r'\A'
            if av is _c.AT_END:
                if flags & _c.SRE_FLAG_MULTILINE:
                    return '$'
                # Python's `$` also matches before a newline that ends the
                # text. RE2 has no lookahead, so this one consumes that
                # newline and sets an empty marker group; `_Pattern._fix`
                # gives the newline back.
                self.order.append(None)
                return _DOLLAR
            if av is _c.AT_END_STRING:
                return r'\z'
            if av is _c.AT_BOUNDARY:
                return r'\b'
            if av is _c.AT_NON_BOUNDARY:
                return r'\B'
        raise _Unsupported

    def charset(self, items, flags):
        negate = bool(items) and items[0][0] is _c.NEGATE
        if negate:
            items = items[1:]
        ascii = 1 if flags & _c.SRE_FLAG_ASCII else 0
        parts = []
        for op, av in items:
            if op is _c.LITERAL:
                parts.append(_literal(av))
            elif op is _c.RANGE:
                parts.append(f'{_literal(av[0])}-{_literal(av[1])}')
            elif op is _c.CATEGORY:
                inside = _CATEGORIES[av][ascii]
                if inside is None:
                    # [\W] is [^\w], but RE2 cannot union a complement
                    # with other members.
                    if len(items) != 1:
                        raise _Unsupported
                    negate = not negate
                    inside = _CATEGORIES[_COMPLEMENTS[av]][ascii]
                parts.append(inside)
            else:
                raise _Unsupported
        if not parts:
            raise _Unsupported
        return '[' + ('^' if negate else '') + ''.join(parts) + ']'


def _regexp(source, longest=False):
    options = _re2.RE2.Options()
    options.log_errors = False
    options.longest_match = longest
    regexp = _re2.RE2(source.encode(), options)
    if not regexp.ok():
        raise _Unsupported
    return regexp


class _Text:
    """A str as the UTF-8 RE2 searches, with its offsets in both units.

    Conversions move forward from the last one, so a scan over the text
    costs time linear in its length."""

    def __init__(self, string, pos, endpos):
        self.string = string
        data = string.encode()
        self.ascii = len(data) == len(string)
        self.byte = self.char = 0
        self.data = data
        start, end = self.to_byte(pos), self.to_byte(endpos)
        # Python treats endpos as the end of the text, for `$`, `\z` and `\b`.
        self.data = data if end == len(data) else data[:end]
        self.start, self.end = start, end

    def to_byte(self, char):
        if self.ascii:
            return char
        if char < self.char:
            self.byte = self.char = 0
        self.byte += _re2.CharLenToBytes(self.data, self.byte, char - self.char)
        self.char = char
        return self.byte

    def to_char(self, byte):
        if self.ascii:
            return byte
        if byte < self.byte:
            self.byte = self.char = 0
        self.char += _re2.BytesToCharLen(self.data, self.byte, byte)
        self.byte = byte
        return self.char

    def next_byte(self, byte):
        return byte + (1 if self.ascii else _re2.CharLenToBytes(self.data, byte, 1))

    def spans(self, spans):
        if self.ascii:
            return list(spans)
        if len(spans) == 1:
            start, stop = spans[0]
            return [(self.to_char(start), self.to_char(stop))]
        chars = {-1: -1}
        for offset in sorted({offset for span in spans for offset in span} - {-1}):
            chars[offset] = self.to_char(offset)
        return [(chars[start], chars[end]) for start, end in spans]


class _Pattern:
    """A compiled pattern that RE2 matches; see the module docstring."""

    __slots__ = ('_sre', '_regexp', '_full', '_longest', '_source', '_full_source', '_markers', '_groups', '_closing')

    def __init__(self, sre, translation):
        self._sre = sre
        self._source = translation.source
        self._full_source = translation.full_source
        self._regexp = _regexp(translation.source)
        self._full = _regexp(translation.full_source) if self._source != self._full_source else self._regexp
        self._longest = None
        # RE2 group numbers: the `$` markers, and Python's groups in order.
        self._markers = [index for index, group in enumerate(translation.order, 1) if group is None]
        self._groups = [0] + [index for index, group in enumerate(translation.order, 1)
                              if group is not None]
        self._closing = {group: order for order, group in enumerate(translation.closing)}

    pattern = property(lambda self: self._sre.pattern)
    flags = property(lambda self: self._sre.flags)
    groups = property(lambda self: self._sre.groups)
    groupindex = property(lambda self: self._sre.groupindex)

    def __repr__(self):
        return repr(self._sre)

    def __eq__(self, other):
        return isinstance(other, _Pattern) and self._sre == other._sre

    def __hash__(self):
        return hash(self._sre)

    def __copy__(self):
        return self

    def __deepcopy__(self, memo):
        return self

    def __reduce__(self):
        return compile, (self.pattern, self.flags)

    def _text(self, string, pos, endpos):
        """The text to search, or None when the standard library must."""
        if not isinstance(string, str):
            return None
        pos = min(max(pos, 0), len(string))
        endpos = min(max(endpos, 0), len(string))
        try:
            return _Text(string, pos, endpos)
        except UnicodeEncodeError:  # a lone surrogate
            return None

    def _one(self, anchor, string, pos, endpos):
        text = self._text(string, pos, endpos)
        if text is None:
            return None, None
        if text.start > text.end:
            return text, None
        regexp = self._full if anchor == _ANCHOR.ANCHOR_BOTH else self._regexp
        spans = self._fix(regexp.Match(anchor, text.data, text.start, text.end), text.end)
        if spans is None:
            return text, None
        return text, _Match(self, string, min(max(pos, 0), len(string)), min(max(endpos, 0), len(string)), text.spans(spans))

    def search(self, string, pos=0, endpos=sys.maxsize):
        text, match = self._one(_ANCHOR.UNANCHORED, string, pos, endpos)
        return self._sre.search(string, pos, endpos) if text is None else match

    def match(self, string, pos=0, endpos=sys.maxsize):
        text, match = self._one(_ANCHOR.ANCHOR_START, string, pos, endpos)
        return self._sre.match(string, pos, endpos) if text is None else match

    def fullmatch(self, string, pos=0, endpos=sys.maxsize):
        text, match = self._one(_ANCHOR.ANCHOR_BOTH, string, pos, endpos)
        return self._sre.fullmatch(string, pos, endpos) if text is None else match

    def _fix(self, spans, end):
        """RE2's spans as Python's groups, or None for no match. A `$` that
        consumed the text's final newline gives it back: whatever ended at
        `end` ends before that newline."""
        if spans[0] == _NULL:
            return None
        if any(spans[marker] != _NULL for marker in self._markers):
            spans = [(start - (start == end), stop - (stop == end)) if start >= 0 else _NULL
                     for start, stop in spans]
        return [spans[index] for index in self._groups] if self._markers else spans

    def _scan(self, text):
        """Every match's group spans, in characters, by Python's rule: after
        an empty match, the next match must not be empty at the same place."""
        pos, end, data = text.start, text.end, text.data
        empty = False
        while pos <= end:
            spans = self._fix(self._regexp.Match(_ANCHOR.UNANCHORED, data, pos, end), end)
            if spans is None:
                return
            if empty and spans[0] == (pos, pos):
                # Python tries the other ways to match at `pos` before moving
                # on. RE2 cannot rank those, so the standard library takes
                # the rest of the scan if a non-empty one exists.
                if self._nonempty_at(data, pos, end):
                    yield from self._scan_sre(text, pos)
                    return
                if pos == end:
                    return
                spans = self._fix(self._regexp.Match(_ANCHOR.UNANCHORED, data, text.next_byte(pos), end), end)
                if spans is None:
                    return
            empty = spans[0][0] == spans[0][1]
            pos = spans[0][1]
            yield text.spans(spans)

    def _nonempty_at(self, data, pos, end):
        # The longest match at `pos` without the `$` markers' branch, and
        # with it: a marker gives back a newline, so the longest raw match
        # need not be the longest one.
        if self._longest is None:
            self._longest = [_regexp(self._full_source, longest=True)]
            if self._full_source != self._source:
                self._longest.append(_regexp(self._source, longest=True))
        for regexp in self._longest:
            spans = self._fix(regexp.Match(_ANCHOR.ANCHOR_START, data, pos, end), end)
            if spans is not None and spans[0][1] > pos:
                return True
        return False

    def _scan_sre(self, text, pos):
        char = text.to_char(pos)
        groups = range(self.groups + 1)
        matches = self._sre.finditer(text.string, char, text.to_char(text.end))
        for match in matches:
            # The standard library starts afresh, so it finds again the empty
            # match at `char` that RE2 found.
            if match.span() == (char, char):
                continue
            yield [match.span(group) for group in groups]

    def finditer(self, string, pos=0, endpos=sys.maxsize):
        text = self._text(string, pos, endpos)
        if text is None:
            return self._sre.finditer(string, pos, endpos)
        pos = min(max(pos, 0), len(string))
        endpos = min(max(endpos, 0), len(string))
        return (_Match(self, string, pos, endpos, spans) for spans in self._scan(text))

    def findall(self, string, pos=0, endpos=sys.maxsize):
        text = self._text(string, pos, endpos)
        if text is None:
            return self._sre.findall(string, pos, endpos)
        groups = self.groups
        found = []
        for spans in self._scan(text):
            if groups == 0:
                found.append(string[spans[0][0]:spans[0][1]])
                continue
            values = tuple('' if start < 0 else string[start:stop] for start, stop in spans[1:])
            found.append(values[0] if groups == 1 else values)
        return found

    def split(self, string, maxsplit=0):
        text = self._text(string, 0, sys.maxsize)
        if text is None or maxsplit < 0:
            return self._sre.split(string, maxsplit)
        pieces, last = [], 0
        for count, spans in enumerate(self._scan(text), 1):
            pieces.append(string[last:spans[0][0]])
            pieces.extend(None if start < 0 else string[start:stop] for start, stop in spans[1:])
            last = spans[0][1]
            if count == maxsplit:
                break
        pieces.append(string[last:])
        return pieces

    def subn(self, repl, string, count=0):
        text = self._text(string, 0, sys.maxsize)
        if text is None or not (callable(repl) or isinstance(repl, str)) or count < 0:
            return self._sre.subn(repl, string, count)
        if callable(repl):
            expand = None
        elif '\\' in repl:
            template = _parser.parse_template(repl, self._sre)
            expand = lambda spans: _expand(template, string, spans)  # noqa: E731
        else:
            expand = lambda spans: repl  # noqa: E731
        pieces, last, done = [], 0, 0
        for spans in self._scan(text):
            pieces.append(string[last:spans[0][0]])
            if expand is None:
                piece = repl(_Match(self, string, 0, len(string), spans))
            else:
                piece = expand(spans)
            if piece:
                pieces.append(piece)
            last = spans[0][1]
            done += 1
            if done == count:
                break
        pieces.append(string[last:])
        return ''.join(pieces), done

    def sub(self, repl, string, count=0):
        return self.subn(repl, string, count)[0]

    def scanner(self, string, pos=0, endpos=sys.maxsize):
        return self._sre.scanner(string, pos, endpos)


def _expand(template, string, spans):
    """A replacement template from `_parser.parse_template`: literals at
    even indices, group numbers at odd ones."""
    pieces = []
    for index, part in enumerate(template):
        if index % 2 == 0:
            pieces.append(part)
        else:
            start, stop = spans[part]
            if start >= 0:
                pieces.append(string[start:stop])
    return ''.join(pieces)


class _Match:
    """A match by a `_Pattern`, with `re.Match`'s interface."""

    __slots__ = ('re', 'string', 'pos', 'endpos', 'regs')

    def __init__(self, pattern, string, pos, endpos, spans):
        self.re = pattern
        self.string = string
        self.pos = pos
        self.endpos = endpos
        self.regs = tuple(spans)

    def _index(self, group):
        if isinstance(group, str):
            index = self.re.groupindex.get(group)
            if index is not None:
                return index
        else:
            try:
                index = operator.index(group)
            except TypeError:
                pass
            else:
                if 0 <= index < len(self.regs):
                    return index
        raise IndexError('no such group')

    def _get(self, group, default=None):
        start, stop = self.regs[self._index(group)]
        return default if start < 0 else self.string[start:stop]

    def group(self, *groups):
        if not groups:
            return self._get(0)
        if len(groups) == 1:
            return self._get(groups[0])
        return tuple(self._get(group) for group in groups)

    def __getitem__(self, group):
        return self._get(group)

    def groups(self, default=None):
        return tuple(self._get(index, default) for index in range(1, len(self.regs)))

    def groupdict(self, default=None):
        return {name: self._get(index, default) for name, index in self.re.groupindex.items()}

    def span(self, group=0):
        return self.regs[self._index(group)]

    def start(self, group=0):
        return self.span(group)[0]

    def end(self, group=0):
        return self.span(group)[1]

    @property
    def lastindex(self):
        """The matched group whose closing parenthesis came last: the one
        that ends last, and of those the one the pattern closes last."""
        closing = self.re._closing
        matched = [(stop, closing[index], index)
                   for index, (start, stop) in enumerate(self.regs[1:], 1) if start >= 0]
        return max(matched)[2] if matched else None

    @property
    def lastgroup(self):
        index = self.lastindex
        for name, group in self.re.groupindex.items():
            if group == index:
                return name
        return None

    def expand(self, template):
        return _expand(_parser.parse_template(template, self.re._sre), self.string, self.regs)

    def __repr__(self):
        return f'<re.Match object; span={self.regs[0]!r}, match={self.group()!r}>'

    def __copy__(self):
        return self

    def __deepcopy__(self, memo):
        return self


@functools.lru_cache(maxsize=512)
def _cached(kind, pattern, flags):
    # `kind` keys a str pattern apart from the equal bytes one.
    sre = _re.compile(pattern, flags)
    if kind is not str or flags & DEBUG:
        return sre
    try:
        return _Pattern(sre, _Translation(_parser.parse(pattern, flags)))
    except _Unsupported:
        return sre


def _compile(pattern, flags):
    if isinstance(pattern, (_Pattern, Pattern)):
        if flags:
            raise ValueError('cannot process flags argument with a compiled pattern')
        return pattern
    if not isinstance(pattern, (str, bytes)):
        return _re.compile(pattern, flags)
    return _cached(type(pattern), pattern, flags)


def compile(pattern, flags=0):
    return _compile(pattern, flags)


def search(pattern, string, flags=0):
    return _compile(pattern, flags).search(string)


def match(pattern, string, flags=0):
    return _compile(pattern, flags).match(string)


def fullmatch(pattern, string, flags=0):
    return _compile(pattern, flags).fullmatch(string)


def finditer(pattern, string, flags=0):
    return _compile(pattern, flags).finditer(string)


def findall(pattern, string, flags=0):
    return _compile(pattern, flags).findall(string)


def split(pattern, string, maxsplit=0, flags=0):
    return _compile(pattern, flags).split(string, maxsplit)


def sub(pattern, repl, string, count=0, flags=0):
    return _compile(pattern, flags).sub(repl, string, count)


def subn(pattern, repl, string, count=0, flags=0):
    return _compile(pattern, flags).subn(repl, string, count)


def purge():
    _cached.cache_clear()
    _re.purge()
