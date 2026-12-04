"""rho_re against the standard library's `re`, which it must agree with."""
import random
import re as sre
import time
import unittest

import rho_re as re


class Differential(unittest.TestCase):
    """Random patterns and texts: every API must give what `re` gives."""

    ATOMS = ['a', 'b', 'é', r'\n', '.', r'\w', r'\W', r'\d', r'\s', r'\S', '[ab]', '[^a]',
             r'[\w\n]', '[a-cé]', '1', ' ', '^', '$', r'\A', r'\Z']

    def pattern(self, rng, depth=0):
        out = ''
        for _ in range(rng.randint(0, 3)):
            roll = rng.random()
            if depth < 3 and roll < 0.2:
                atom = '(' + self.pattern(rng, depth + 1) + ')'
            elif depth < 3 and roll < 0.27:
                atom = '(?:' + self.pattern(rng, depth + 1) + '|' + self.pattern(rng, depth + 1) + ')'
            elif depth < 3 and roll < 0.32:
                atom = f'(?P<g{rng.randint(0, 10**6)}>' + self.pattern(rng, depth + 1) + ')'
            elif depth < 3 and roll < 0.36:
                atom = '(?' + rng.choice('ims') + ':' + self.pattern(rng, depth + 1) + ')'
            else:
                atom = rng.choice(self.ATOMS)
            # A repeated body that can match empty is where RE2 and
            # backtracking legitimately part (see the module docstring), so
            # only repeat atoms that cannot.
            if rng.random() < 0.35 and sre.compile(atom).fullmatch('') is None:
                atom = '(?:' + atom + ')' + rng.choice(['*', '+', '?', '{2}', '{1,3}', '{0,2}']) + rng.choice(['', '?'])
            out += atom
        return out

    @staticmethod
    def observe(match):
        if match is None:
            return None
        return (match.span(), match.regs, match.groups(), match.groupdict(), match.lastindex,
                match.lastgroup, match.pos, match.endpos, match.expand(r'[\g<0>]'))

    def test_random_patterns_agree_with_re(self):
        rng = random.Random(20261204)
        translated = 0
        for _ in range(1500):
            source = rng.choice(['', '(?i)', '(?m)', '(?s)', '(?a)']) + self.pattern(rng)
            ours, theirs = re.compile(source), sre.compile(source)
            translated += type(ours) is not sre.Pattern
            for _ in range(5):
                text = ''.join(rng.choice('ab1 \né') for _ in range(rng.randint(0, 10)))
                pos, end = sorted([rng.randint(-1, len(text) + 1), rng.randint(-1, len(text) + 2)])
                count = rng.choice([0, 1, 2])
                for name, call in [
                    ('search', lambda p: self.observe(p.search(text, pos, end))),
                    ('match', lambda p: self.observe(p.match(text, pos, end))),
                    ('fullmatch', lambda p: self.observe(p.fullmatch(text, pos, end))),
                    ('findall', lambda p: p.findall(text, pos, end)),
                    ('finditer', lambda p: [self.observe(m) for m in p.finditer(text, pos, end)]),
                    ('subn', lambda p: p.subn(r'<\g<0>\1>' if p.groups else r'<\g<0>>', text, count)),
                    ('sub callable', lambda p: p.sub(lambda m: str(m.span()), text)),
                    ('split', lambda p: p.split(text, count)),
                ]:
                    with self.subTest(name=name, pattern=source, text=text, pos=pos, end=end):
                        self.assertEqual(call(ours), call(theirs))
        # The comparison above means something only if RE2 did the matching.
        self.assertGreater(translated, 1400)


class Behaviour(unittest.TestCase):
    def test_a_backtracking_pattern_finishes_in_linear_time(self):
        # The pattern that held a worker's GIL for hours: `re` rescans every
        # run of non-quote, non-space characters from each start in it.
        text = 'A' * 400_000 + ' x/screenshot_table.py'
        started = time.monotonic()
        self.assertEqual(re.findall(r'[^"\s]*/screenshot_table\.py', text), ['x/screenshot_table.py'])
        self.assertLess(time.monotonic() - started, 1)

    def test_an_empty_match_followed_by_a_preferred_longer_one_matches_like_re(self):
        # After the empty match at 0, Python takes 'a' at 0; RE2 alone would skip it.
        self.assertEqual(re.findall('|a', 'aa'), ['', 'a', '', 'a', ''])
        self.assertEqual(re.sub('|a', '-', 'ab'), sre.sub('|a', '-', 'ab'))

    def test_spans_count_characters_not_utf8_bytes(self):
        match = re.search(r'(b+)', 'ééébb')
        self.assertEqual(match.span(1), (3, 5))
        self.assertEqual(re.sub('b', 'X', 'é😀b', count=1), 'é😀X')

    def test_unicode_classes_follow_python(self):
        text = 'ç٣ _x '
        for pattern in [r'\w', r'\d', r'\s', r'\W', r'\S', r'(?a)\w', r'(?a)\s']:
            self.assertEqual(re.findall(pattern, text), sre.findall(pattern, text), pattern)

    def test_a_dollar_before_a_final_newline_matches_like_re(self):
        self.assertEqual(re.search('foo$', 'foo\n').span(), (0, 3))
        self.assertIsNone(re.search('foo$', 'foo\nbar'))
        self.assertEqual(re.compile('a$').search('ab', 0, 1).span(), (0, 1))

    def test_pos_does_not_move_the_start_of_the_text(self):
        self.assertIsNone(re.compile('^b').search('ab', 1))
        self.assertEqual(re.compile('b').match('ab', 1).span(), (1, 2))

    def test_word_boundaries_are_ascii(self):
        # The accepted difference: RE2's \b does not know that é is a letter.
        self.assertEqual(re.findall(r'\w+\b', 'café'), ['caf'])
        self.assertEqual(re.findall(r'\bcat\b', 'a cat sat'), ['cat'])

    def test_patterns_re2_cannot_express_use_re(self):
        for pattern in [r'a(?=b)', r'(?<!a)b', r'(a)\1', r'(a)?(?(1)b|c)', r'a*+', r'(?>a)', b'a', r'[\W\d]']:
            self.assertIs(type(re.compile(pattern)), sre.Pattern, pattern)
        self.assertEqual(re.findall(r'(\w)\1', 'aabcc'), ['a', 'c'])

    def test_module_interface_matches_re(self):
        self.assertEqual([name for name in sre.__all__ if not hasattr(re, name)], [])
        with self.assertRaises(sre.error):
            re.compile('(')
        with self.assertRaises(ValueError):
            re.compile(re.compile('a'), re.I)
        self.assertIs(re.compile('a+', re.I), re.compile('a+', re.I))
        match = re.search(r'(?P<word>\w+) (?P<rest>.*)', 'hi there')
        self.assertEqual((match['word'], match.group('rest', 1), match.lastgroup), ('hi', ('there', 'hi'), 'rest'))
        self.assertEqual(match.expand(r'\g<rest>-\1'), 'there-hi')
        self.assertEqual(repr(re.search('b', 'ab')), "<re.Match object; span=(1, 2), match='b'>")
        with self.assertRaises(IndexError):
            match.group(3)


if __name__ == '__main__':
    unittest.main()
