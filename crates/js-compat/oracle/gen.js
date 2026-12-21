// Case generators for the differential test.
//
//   node oracle/gen.js random <count> <seed>   random patterns biased to tricky syntax
//   node oracle/gen.js dense <count> <seed>    mostly valid random patterns over a small alphabet
//   node oracle/gen.js str <count> <seed>      replace, replaceAll and split with string patterns
//   node oracle/gen.js classes <count> <seed>  case-insensitive classes of ranges, over every code unit
//   node oracle/gen.js unicode <count> <seed>  random patterns with the u flag, property escapes and astral text
//   node oracle/gen.js udense <count> <seed>   valid u-flag patterns over a small alphabet with astral and case-folding characters
//   node oracle/gen.js fixed                   hand-written cases for every feature
//   MASKITO=<checkout> node oracle/gen.js maskito   every regex of maskito core/kit with mixed inputs
//                                              (a Maskito checkout with node_modules, as scripts/prepare.sh of maskito-rs makes)
//
// Each line is a case: {id, p, f, inputs, li, tpl, mode}; strings are arrays of
// UTF-16 code units.
'use strict';

const fs = require('fs');
const path = require('path');

const toUnits = (s) => Array.from({ length: s.length }, (_, i) => s.charCodeAt(i));

function mulberry32(a) {
  return function () {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const JUNK = [
  '{name} has {count} items',
  './x/**/*.json',
  'a\u{1F600}b\u{1F600}c',
  'key_name-1',
  '[..]',
  '\u03A3\u038A\u03A3\u03A5\u03A6\u039F\u03A3',
  'stra\u00DFe',
  '  padded  ',
  'line1\nline2',
  '12/34',
  '1 234 567,89',
  '+7 (999) 123-45-67',
  '\uFF11\uFF12\uFF13',
  '\uD83D',
  '\uDE00x\uD83D',
  '',
];

const BASE_LIT = [
  'a', 'b', 'c', 'x', 'A', 'B', 'z', '0', '1', '2', '9', ' ', '-', ',', ':', '_', '"', "'", '=', '#', '%', '@', '~', '!', '<', '>', '&',
  '\u00DF', '\u017F', '\u212A', 'k', 'K', 's', 'S', '\u00B5', '\u03BC', '\u039C', '\u03C3', '\u03C2', '\u03A3', '\u0130', '\u0131', 'i', 'I',
  '\uD83D', '\uDE00', '\uFF11', '\u2028', '\n', '\r', '\t', '\u00E9', '\u00C9', '\u00FF', '\u0178', '\u01C5', '\u01C6', '\u01C4', '\u1E9E',
  '\u0345', '\u03B9', '\u1FBE', '\u0399', '\u00D7', '\u00F7', '\u0000', '\u00A0', '\uFEFF', '\u3000', 'y', 'Y', '{', '}', ']',
];

const BASE_ESC = [
  '\\d', '\\D', '\\w', '\\W', '\\s', '\\S', '\\b', '\\B', '\\n', '\\r', '\\t', '\\v', '\\f', '\\0', '\\00', '\\01', '\\07', '\\08', '\\1',
  '\\2', '\\3', '\\4', '\\8', '\\9', '\\10', '\\11', '\\12', '\\19', '\\377', '\\400', '\\777', '\\x41', '\\x4', '\\xg', '\\x', '\\xff',
  '\\u0041', '\\u004', '\\u{41}', '\\u{2}', '\\u', '\\uD83D', '\\uDE00', '\\u00df', '\\u212a', '\\cA', '\\cz', '\\c1', '\\c_', '\\c',
  '\\c!', '\\k', '\\k<a>', '\\k<b>', '\\k<n1>', '\\k<', '\\k<a', '\\p{L}', '\\P{L}', '\\p', '\\-', '\\/', '\\.', '\\*', '\\?', '\\(',
  '\\)', '\\[', '\\]', '\\{', '\\}', '\\|', '\\^', '\\$', '\\\\', '\\a', '\\e', '\\z', '\\_', '\\ ', '\\\u00E9', '\\\u2028', '\\\n',
  '\\q', '\\K', '\\M',
];

const BASE_CLASS_ESC = [
  '\\d', '\\D', '\\w', '\\W', '\\s', '\\S', '\\b', '\\B', '\\-', '\\c1', '\\c_', '\\cA', '\\c', '\\c!', '\\x41', '\\x4', '\\u0041',
  '\\u{41}', '\\0', '\\08', '\\1', '\\12', '\\8', '\\k', '\\k<a>', '\\]', '\\[', '\\\\', '\\^', '\\n', '\\p', '\\.', '\\uD83D', '\\377',
];

const GROUP_OPEN = [
  '(', '(', '(', '(?:', '(?:', '(?<a>', '(?<b>', '(?<n1>', '(?<a>', '(?=', '(?!', '(?<=', '(?<!', '(?<=', '(?<!', '(?i:', '(?-i:',
  '(?m:', '(?s:', '(?ims:', '(?i-ms:', '(?-ims:', '(?s-i:', '(?i-i:', '(?-:', '(?ii:', '(?x:', '(?', '(?<', '(?<1a>',
  '(?<\\u0061>', '(?<a\\u{62}>', '(?<$>', '(?<_x>', '(?<\u00E9>', '(?<\uD835\uDC00>', '(?<\\uD835\\uDC00>', '(?<a-b>', '(?-',
  '(?i', '(?m-:', '(?<\\u{1d400}>', '(?<a\\>', '(?<\\x61>',
];

const QUANT = [
  '*', '+', '?', '*?', '+?', '??', '{2}', '{0}', '{1}', '{0,1}', '{1,3}', '{2,}', '{0,}', '{3,2}', '{,2}', '{', '{1', '{1,', '{a}',
  '{2}?', '{1,2}?', '{0,2}?', '{2,3}', '{1,}?',
];
const BIG_QUANT = ['{99999999999}', '{2147483647}', '{2147483648,}', '{0,2147483647}', '{3,99999999999}', '{100}', '{0,100}?'];

const TEMPLATES = [
  '$&', '$1', '$2', '$10', '$01', '$00', '$0', '$$', '$`', "$'", '$<a>', '$<n1>', '$<', '$<x', '$<b>$<a>', 'x$1y$2z', '$', '$9',
  '$99', '$<>', '[$&]', '$11', '$3$2$1', '$<a', '-$<b>-', '$2$', '$$1', '$<a>$1',
];

const U_LIT = [
  '\\u{1F600}', '\\u{1F601}', '\\u{10400}', '\\u{10428}', '\\u{1D400}', '\\u0390', '\\u1FD3', '\\u1E9E', '\\u03A3', 'i', 'I', '\\u{E0041}',
  '\u{1F600}', '\u{10428}',
];
const U_ESC = [
  '\\p{L}', '\\p{Lu}', '\\p{Ll}', '\\p{M}', '\\p{N}', '\\p{Nd}', '\\P{L}', '\\P{Lu}', '\\p{Extended_Pictographic}', '\\p{Emoji_Modifier}',
  '\\p{Emoji}', '\\p{sc=Greek}', '\\p{scx=Grek}', '\\p{Script=Latin}', '\\p{Any}', '\\p{ASCII}', '\\P{Assigned}', '\\p{gc=Cs}',
  '\\p{Lowercase}', '\\p{White_Space}', '\\p{General_Category=Letter}', '\\p{Script_Extensions=Deseret}', '\\p{l}', '\\p{Latin}',
  '\\p{L', '\\pL', '\\p{}', '\\p{=L}', '\\p{gc=}', '\\p{Lowercase=Y}', '\\u{110000}', '\\u{}', '\\u{0}', '\\u{D83D}', '\\u{DE00}',
  '\\uD83D\\uDE00', '\\u{1F600}', '\\u{10ffff}', '\\c0', '\\x4', '\\00', '\\01', '\\0', '\\-', '\\k<a>', '\\8',
];
const U_CLASS_ESC = [
  '\\p{L}', '\\P{Ll}', '\\p{Nd}', '\\p{sc=Grek}', '\\p{Foo}', '\\u{1F600}', '\\u{10400}', '\\uD83D\\uDE00', '\\uD83D', '\\uDE00', '\\-',
  '\\01', '\\c_',
];
const U_EXTRA_INPUT = ['\u{1F600}', '\u{1F601}', '\u{10400}', '\u{10428}', '\u{1D400}', '\u0390', '\u1FD3', '\u1E9E', 'I', 'i', '\u0130', '\u0131'];

function makeGen(rng, unicode = false) {
  const int = (lo, hi) => lo + Math.floor(rng() * (hi - lo + 1));
  const pick = (a) => a[Math.floor(rng() * a.length)];
  const chance = (p) => rng() < p;
  const LIT = unicode ? BASE_LIT.concat(U_LIT, U_LIT) : BASE_LIT;
  const ESC = unicode ? BASE_ESC.concat(U_ESC, U_ESC) : BASE_ESC;
  const CLASS_ESC = unicode ? BASE_CLASS_ESC.concat(U_CLASS_ESC, U_CLASS_ESC) : BASE_CLASS_ESC;

  function genClass() {
    let s = '[';
    if (chance(0.3)) s += '^';
    const n = int(0, 4);
    for (let i = 0; i < n; i++) {
      const r = rng();
      if (r < 0.35) s += pick(LIT.filter((c) => c !== ']'));
      else if (r < 0.55) {
        const a = pick(LIT.filter((c) => c !== ']'));
        const b = pick(LIT.filter((c) => c !== ']'));
        s += a + '-' + b;
      } else if (r < 0.8) s += pick(CLASS_ESC);
      else if (r < 0.9) s += pick(CLASS_ESC) + '-' + pick(LIT.filter((c) => c !== ']'));
      else s += pick(['-', '^', '[', '(', ')', '|', '.', '*', '$', '{', '}', '/']);
    }
    if (chance(0.03)) return s; // unterminated
    return s + ']';
  }

  function genAtom(depth) {
    const r = rng();
    if (r < 0.32) return pick(LIT);
    if (r < 0.52) return pick(ESC);
    if (r < 0.64) return genClass();
    if (r < 0.69) return '.';
    if (r < 0.74) return pick(['^', '$', '\\b', '\\B']);
    if (r < 0.77) return pick([')', '|', '*', '+', '?', '{2}', '(?<a>', '(?:']);
    if (depth < 3) {
      const open = pick(GROUP_OPEN);
      return open + genAlt(depth + 1) + (chance(0.97) ? ')' : '');
    }
    return pick(LIT);
  }

  function genTerm(depth) {
    const atom = genAtom(depth);
    if (!chance(0.35)) return atom;
    const single = atom.length === 1 || (atom.length <= 2 && atom[0] === '\\') || atom[0] === '[' || atom === '.';
    if (single && chance(0.08)) return atom + pick(BIG_QUANT);
    return atom + pick(QUANT);
  }

  function genSeq(depth) {
    const n = int(0, depth === 0 ? 5 : 3);
    let s = '';
    for (let i = 0; i < n; i++) s += genTerm(depth);
    return s;
  }

  function genAlt(depth) {
    let s = genSeq(depth);
    while (chance(depth === 0 ? 0.25 : 0.3)) s += '|' + genSeq(depth);
    return s;
  }

  function genFlags() {
    let f = '';
    for (const c of ['g', 'i', 'm', 's', 'y', 'd']) if (chance(c === 'd' ? 0.05 : c === 'g' ? 0.4 : 0.25)) f += c;
    if (unicode) f += 'u';
    // Invalid flags; v alone is valid but out of scope (jsre refuses it).
    if (chance(0.01)) f = pick(['gg', 'x', 'uv', 'G', 'l', ' ', 'gimsyd', 'dgimsuvy', 'yy', 'dgimsyx', 'gimsydgims', 'iui', 'vgv']);
    if (chance(0.05)) f = f.split('').reverse().join('');
    return f;
  }

  function mutate(s, alphabet) {
    const a = Array.from({ length: s.length }, (_, i) => s[i]);
    const k = int(1, 3);
    for (let j = 0; j < k; j++) {
      const r = rng();
      const at = int(0, a.length);
      if (r < 0.4) a.splice(at, 0, pick(alphabet));
      else if (r < 0.7 && a.length) a.splice(Math.min(at, a.length - 1), 1);
      else if (a.length) a[Math.min(at, a.length - 1)] = pick(alphabet);
    }
    return a.join('');
  }

  function genInput(pattern, maxLen) {
    // Literal characters of the pattern are likely to match.
    const alphabet = Array.from(pattern.replace(/\\./g, '')).flatMap((c) => (c.length > 1 ? [c[0], c[1]] : [c]));
    const extra = ['a', 'b', 'A', '1', '0', ' ', '-', '\n', '\u017F', '\u212A', 'k', '\u00DF', '\uD83D', '\uDE00', '_', '9', 'x', 'B'];
    if (unicode) extra.push(...U_EXTRA_INPUT, ...Array.from(pattern).filter((c) => c.length > 1));
    const pool = alphabet.length ? alphabet.concat(extra) : extra;
    const r = rng();
    let s;
    if (r < 0.25) s = pick(JUNK);
    else if (r < 0.45) s = mutate(pick(JUNK), pool);
    else {
      const n = int(0, maxLen);
      s = '';
      for (let i = 0; i < n; i++) s += pick(pool);
    }
    if (s.length > 26) s = s.slice(0, 26);
    return s;
  }

  function nestedQuantifiers(p) {
    // A quantified group that contains a quantifier: inputs stay short.
    let depth = 0;
    const quantAt = [];
    for (let i = 0; i < p.length; i++) {
      if (p[i] === '\\') {
        i++;
        continue;
      }
      if (p[i] === '(') depth++;
      if (p[i] === ')') depth--;
      if ('*+?{'.includes(p[i])) quantAt.push(depth);
    }
    return quantAt.some((d) => d > 0) && quantAt.length >= 2;
  }

  function genCase(id) {
    const p = genAlt(0);
    const f = genFlags();
    const maxLen = nestedQuantifiers(p) ? 10 : 18;
    const inputs = [];
    for (let i = 0; i < 3; i++) {
      let s = genInput(p, maxLen);
      if (nestedQuantifiers(p) && s.length > 14) s = s.slice(0, 14);
      inputs.push(s);
    }
    const len = inputs[0].length;
    const li = [int(0, 2), int(0, len + 1), len, len + 1];
    const tpl = [pick(TEMPLATES), pick(TEMPLATES) + pick(TEMPLATES)];
    return { id, p: toUnits(p), f, inputs: inputs.map(toUnits), li, tpl: tpl.map(toUnits) };
  }

  return { genCase };
}

// Hand-written cases: every construct the task lists, with inputs chosen to
// exercise it.
function fixedCases() {
  const list = [];
  const add = (p, f, inputs, tpl = ['$&', '[$1|$2]', '$<a>']) => list.push({ p, f, inputs, tpl });
  const all = (p, inputs) => {
    for (const f of ['', 'g', 'i', 'gi', 'y', 'gy', 'm', 's', 'gimsy']) add(p, f, inputs);
  };
  // Annex B literals and escapes.
  all(']', [']', 'a]b']);
  all('}', ['}', '{}']);
  all('{', ['{', 'a{']);
  all('a{', ['a{', 'aa']);
  all('a{1', ['a{1', 'a']);
  all('a{1,', ['a{1,', 'a']);
  all('a{,2}', ['a{,2}', 'aa']);
  all('x{1}{', ['x{', 'xx{']);
  all('\\c', ['\\c', 'c', '\\']);
  all('\\cA\\cz\\c1', ['\u0001\u001a\\c1']);
  all('[\\c1\\c_\\c]', ['\u0011', '\u001f', '\\', 'c', '1']);
  all('[\\c!]', ['\\', 'c', '!']);
  all('\\c!', ['\\c!']);
  all('\\0\\00\\01\\07\\08\\377\\400', ['\u0000\u0000\u0001\u0007\u00008\u00ff\u00200']);
  all('\\8\\9', ['89']);
  all('(a)\\1\\2', ['aa\u0002', 'aa']);
  all('\\1(a)', ['a', '\u0001a']);
  all('(a)\\10', ['a\b', 'aa0']);
  all('(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\\10', ['abcdefghijj', 'abcdefghija0']);
  all('(a)(b)(c)(d)(e)(f)(g)(h)(i)\\10', ['abcdefghi\b', 'abcdefghia0']);
  all('\\11(a)', ['\ta', 'a']);
  all('[\\1]', ['\u0001', '1']);
  all('\\x41\\x4\\xg\\x', ['Ax4xgx']);
  all('\\u0041\\u004\\u{41}\\u{2}\\u', ['Au004u{41}uuu']);
  all('\\u{2}', ['uu', 'u{2}']);
  all('\\p{L}\\P{L}', ['p{L}P{L}', 'aB']);
  all('\\k', ['k', '\\k']);
  all('\\k<a>', ['k<a>']);
  all('[\\k]', ['k']);
  all('\\a\\e\\z\\_\\ \\-', ['aez_ -']);
  all('[\\b]', ['\b', 'b']);
  all('[\\d-z]', ['5', '-', 'z', 'y']);
  all('[a-\\d]', ['a', '-', '5', 'b']);
  all('[\\w-\\d]', ['a', '-', '%']);
  all('[-a]', ['-', 'a']);
  all('[a-]', ['-', 'a']);
  all('[]', ['', 'a']);
  all('[^]', ['', 'a', '\n']);
  all('[\\]]', [']']);
  all('[\\-]', ['-']);
  all('[\\^]', ['^']);
  all('(?=a)*a', ['a']);
  all('(?=a)+a', ['a']);
  all('(?=(a))?a', ['a']);
  all('(?=(a)){2}a', ['a']);
  all('(?!a)*b', ['b']);
  all('(?=a){0}a', ['a']);
  // Named groups.
  all('(?<a>x)\\k<a>', ['xx', 'xX']);
  all('\\k<a>(?<a>x)', ['x']);
  all('(?<\\u0061>x)\\k<a>', ['xx']);
  all('(?<a\\u{62}>x)\\k<ab>', ['xx']);
  all('(?<\\uD835\\uDC00>x)', ['x']);
  all('(?<\uD835\uDC00>x)', ['x']);
  all('(?<a>x)|(?<a>y)', ['x', 'y', 'z']);
  all('(?:(?<a>x)|(?<a>y))\\k<a>', ['xx', 'yy', 'xy', 'yx']);
  all('(?<a>x)|(?<b>y)|(?<a>z)', ['x', 'y', 'z']);
  all('(?<a>(?<a>x)|y)', ['x', 'y']);
  all('(?<a>(?<a>x)y|z)\\k<a>', ['xyxyx', 'xyx', 'zz']);
  all('(?<a>x)(?:|(?<a>y))', ['xy', 'x']);
  all('(?:a|(?<n>x))(?:b|(?<n>y))', ['ab', 'xy', 'ay', 'xb']);
  all('(?<a>y|(?<a>x))', ['x']);
  all('(?:(?<a>x)|y)(?<a>z)', ['xz']);
  all('(?<n>a(?<n>b))|c', ['ab']);
  all('(?:(?<n>a)|(?<m>b))(?<m>c)', ['ac']);
  all('(?<a>.)(?<b>.)', ['xy']);
  // Lookbehind.
  all('(?<=\\$)\\d+', ['$12 34']);
  all('(?<!\\$)\\d+', ['$12 34']);
  all('(?<=(\\d+)(\\d+))$', ['1053']);
  all('(?<=\\1(a))b', ['aab', 'ab']);
  all('(?<=(a)\\1)b', ['aab', 'ab']);
  all('(?<=(?<a>\\w){3})f', ['abcdef']);
  all('(?<=a(?=b)b)c', ['abc']);
  all('(?<=^|,)\\w', ['a,b']);
  all('(?<=a+)b', ['aaab']);
  all('(?<=a+?)b', ['aaab']);
  all('(?<=(a+))b', ['aaab']);
  all('(?<=(a+?))b', ['aaab']);
  all('(?<=(?:(a)|b)+)c', ['abac', 'bac']);
  all('(?<=\\b)a', ['ba a']);
  // Modifiers.
  all('(?i:a)b', ['Ab', 'AB']);
  all('(?-i:a)b', ['aB', 'AB']);
  all('(?i:a(?-i:b))', ['Ab', 'AB']);
  all('(?m:^a$)', ['x\na\ny']);
  all('(?s:.)', ['\n']);
  all('(?ims-:a)', ['a']);
  all('(?i-i:a)', ['a']);
  all('(?-:a)', ['a']);
  all('(?i:\\w)', ['\u017f', 'K', '\u212a']);
  all('(?i:(a)\\1)', ['aA']);
  all('(a)(?i:\\1)', ['aA']);
  all('(?i:[a-z])', ['K', '\u212a']);
  // Backreferences.
  all('(a)|\\1b', ['b', 'ab']);
  all('\\1(a)', ['aa']);
  all('(a\\1)', ['aa']);
  all('(?:(a)|b)\\1', ['aa', 'bb', 'b']);
  all('(a*)+', ['aaa', 'b']);
  all('(a*)*', ['aaa', 'b']);
  all('(a*?)*', ['aaa']);
  all('(?:a?)*?b', ['aab']);
  all('(a|ab)(c|bcd)(d*)', ['abcd']);
  all('((a)|b)+', ['ab', 'ba']);
  all('(z)((a+)?(b+)?(c))*', ['zaacbbbcac']);
  all('(a)|(b)', ['b']);
  all('(?:(a)|b)*', ['ab', 'ba']);
  all('(?:(a)|(b))+', ['ab']);
  all('()*', ['']);
  all('(){2}', ['']);
  all('(?:){3}', ['']);
  all('(a?){3}', ['', 'a', 'aa']);
  all('(a?){2,}', ['', 'a', 'aa']);
  all('(a?)*?$', ['aa']);
  all('(?:a|()){2}b', ['b', 'ab']);
  all('(.*?)a(?!(a+)b\\2c)\\2(.*)', ['baaabaac']);
  // Case-insensitive.
  all('\u017f', ['s', 'S', '\u017f']);
  all('K', ['k', '\u212a']);
  all('\u00df', ['SS', 'ss', '\u1e9e', '\u00df']);
  all('\u1e9e', ['\u00df', '\u1e9e']);
  all('[a-z]', ['K', '\u212a', '\u017f', 'S']);
  all('[^a-z]', ['K', '\u212a', '\u017f', 'S', '1']);
  all('\\w', ['\u017f', '\u212a', '_']);
  all('\\W', ['\u017f', '\u212a', 'k', 'S']);
  all('[\\W]', ['\u017f', 'k']);
  all('\u03c3', ['\u03a3', '\u03c2', '\u03c3']);
  all('\u00b5', ['\u03bc', '\u039c']);
  all('\u0130', ['i', 'I', '\u0131', '\u0130']);
  all('\u0131', ['i', 'I']);
  all('\u01c5', ['\u01c4', '\u01c6', '\u01c5']);
  all('\u0345', ['\u03b9', '\u0399', '\u1fbe']);
  all('\\b\u017f\\b', ['\u017f']);
  all('(\u017f)\\1', ['\u017fs', '\u017f\u017f']);
  // Assertions and multiline.
  all('^a$', ['a', 'a\n', '\na', 'b\na\nc']);
  all('^$', ['', '\n', '\r\n', '\u2028']);
  all('a$|^b', ['ba', 'ab']);
  all('\\b', ['', 'a', ' a ']);
  all('\\B', ['', 'a', ' a ']);
  all('.', ['\n', '\r', '\u2028', '\u2029', '\u0085', 'a']);
  all('\\s', ['\u0009\u000a\u000b\u000c\u000d\u0020\u00a0\u1680\u2000\u200a\u2028\u2029\u202f\u205f\u3000\ufeff\u0085\u180e\u200b']);
  all('\\S+', ['\u0085\u180e\u200b']);
  // Quantifiers.
  all('a{2147483647}', ['aaa']);
  all('a{2147483648}', ['aaa']);
  all('a{99999999999,}', ['aaa']);
  all('a{0,99999999999}', ['aaa']);
  all('a{2,1}', ['aa']);
  all('a{0}', ['a']);
  all('(a){0}', ['a']);
  all('a??', ['a']);
  all('a*?', ['aa']);
  all('a{1,3}?', ['aaa']);
  all('(?:ab){2,3}', ['abababab']);
  all('(?:ab){2,3}?', ['abababab']);
  all('x*y+$', ['xxyy', 'xxyyx']);
  all('(\\d{3})+(?!\\d)', ['1234567']);
  // Surrogates.
  all('\uD83D', ['\u{1F600}', '\uD83D']);
  all('\uDE00', ['\u{1F600}']);
  all('.', ['\u{1F600}']);
  all('[\uD83D\uDE00]', ['\u{1F600}']);
  all('\u{1F600}+', ['\u{1F600}\u{1F600}']);
  all('[^x]', ['\uDE00']);
  // Errors.
  for (const p of [
    '(', ')', 'a)', '(?', '(?<', '(?<a', '(?<a>', '(?<1>a)', '(?<a>a)(?<a>b)', '\\k<b>(?<a>x)', '\\k<a', '[', '[a', '[\\', '\\',
    'a**', 'a+*', '*', '+a', '?', '{1}', '{1,}', 'a{2,1}', '[b-a]', '[\\d-\\w', '(?<=a)*', '(?<=a)+', '(?<!a){2}', '(?i-i:a)',
    '(?ii:a)', '(?-:a)', '(?--i:a)', '(?i-m-s:a)', '(?x:a)', '(?i=a)', '(?i<a>b)', '(?-i)', '(?<a\\>', '(?<\\u{110000}>)',
    '(?<\\u0030>)', '(?<a\\uD800>)', '\\k<a\\u>(?<a>)', '(?<a>)\\k', '(?<a>)[\\k]', '(?<a>)\\k<b>', '^*', '$+', '\\b*', '\\B{2}',
    '(?=a){2,1}', 'a{2,1', '((((((((((a))))))))))\\11', 'a|*', '|*', '(?:)*', '[a-\\d-z]', '[\\c-a]', '(?<=x)?', '(?<a>a)|(?<a>b)(?<a>c)',
  ]) {
    add(p, '', ['']);
    add(p, 'gi', ['']);
  }
  return list;
}

// Every regular expression in maskito's core and kit sources.
function maskitoCases() {
  if (!process.env.MASKITO) {
    process.stderr.write('gen.js maskito needs MASKITO=<a Maskito checkout with node_modules>\n');
    process.exit(2);
  }
  const root = path.resolve(process.env.MASKITO);
  const ts = require(path.join(root, 'node_modules/typescript'));
  const roots = [path.join(root, 'projects/core/src'), path.join(root, 'projects/kit/src')];
  const files = [];
  const walk = (d) => {
    for (const e of fs.readdirSync(d, { withFileTypes: true })) {
      const p = path.join(d, e.name);
      if (e.isDirectory()) walk(p);
      else if (/\.ts$/.test(e.name)) files.push(p);
    }
  };
  roots.forEach(walk);
  const found = [];
  const dynamic = [];
  for (const file of files) {
    const text = fs.readFileSync(file, 'utf8');
    const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true);
    const visit = (node) => {
      if (node.kind === ts.SyntaxKind.RegularExpressionLiteral) {
        const t = node.text;
        const slash = t.lastIndexOf('/');
        found.push({ file, p: t.slice(1, slash), f: t.slice(slash + 1), from: 'literal' });
      } else if (
        (ts.isNewExpression(node) || ts.isCallExpression(node)) &&
        ts.isIdentifier(node.expression) &&
        node.expression.text === 'RegExp'
      ) {
        const args = node.arguments || [];
        const src = args.map((a) => a.getText(sf));
        let ok = true;
        const vals = args.map((a) => {
          if (ts.isStringLiteral(a) || ts.isNoSubstitutionTemplateLiteral(a)) return a.text;
          ok = false;
          return null;
        });
        if (ok && vals.length) found.push({ file, p: vals[0], f: vals[1] || '', from: 'new RegExp' });
        else dynamic.push({ file: path.relative(root, file), args: src });
      }
      ts.forEachChild(node, visit);
    };
    visit(sf);
  }
  return { found, dynamic, fileCount: files.length };
}

// Patterns maskito builds at run time (the `dynamic` constructors above),
// built the way its code builds them, over the option values it accepts.
function maskitoDynamicPatterns() {
  const reRegExpChar = /[\\^$.*+?()[\]{}|]/g;
  const reHasRegExpChar = new RegExp(reRegExpChar.source);
  const escapeRegExp = (str) => (str && reHasRegExpChar.test(str) ? str.replaceAll(reRegExpChar, String.raw`\$&`) : str);
  const NBSP = '\u00A0';
  const MINUS = '\u2212';
  const HYPHEN = '-';
  const EN = '\u2013';
  const EM = '\u2014';
  const JP = '\u30FC';
  const PSEUDO_MINUSES = [HYPHEN, EN, EM, JP, MINUS];
  const out = [];
  const add = (p, f = '') => out.push([p, f]);
  const allOptional = (str) => (str ? str.split('').map((c) => `${escapeRegExp(c)}?`).join('') : '');
  add(reRegExpChar.source, 'g');
  add(reHasRegExpChar.source);
  for (let n = 1; n <= 8; n++) {
    add(String.raw`(\d[^\d]*){0,${n - 1}}\d?`);
    add(String.raw`(\D*\d){${n}}`);
    add(String.raw`(\D*\d[^\d\s]*){1,${n}}`, 'g');
  }
  const decimals = ['.', ',', ''];
  const thousands = ['', ' ', NBSP, ',', '.', '_', "'", '\u2009', '\u202F'];
  const prefixes = ['', '$', '\u20AC ', 'USD ', '-', MINUS, '+7 ', '(', '[x]'];
  const postfixes = ['', ' \u20BD', '%', ' kg', '$', ' USD', '.', ')', '\u00A0\u20AC'];
  for (const ds of decimals) {
    add(String.raw`^(\D+)?${escapeRegExp(ds)}`);
    add(String.raw`^\D*${escapeRegExp(ds)}`);
    add(escapeRegExp(ds), 'gi');
    add(`${escapeRegExp(ds)}.*$`, 'g');
    const pseudo = ['.', ',', '\u0431', '\u044E'].filter((x) => x !== ds);
    add(`[${pseudo.join('')}]`, 'gi');
    const seps = [...pseudo, ds].map((x) => `\\${x}`).join('');
    add(`^[${seps}]`);
    add(`[${seps}]$`);
    add(`[${[ds, ...pseudo].map(escapeRegExp).join('')}]`, 'i');
  }
  for (const ts of thousands) {
    const e = escapeRegExp(ts);
    add(String.raw`^(\D+)?[0${e}]+(?=0)`);
    add(String.raw`^(\D+)?[0${e}]+(?=[1-9])`);
  }
  for (const minusSign of [MINUS, HYPHEN]) {
    const pseudo = PSEUDO_MINUSES.filter((x) => x !== minusSign);
    add(`[${pseudo.join('')}]`, 'gi');
    const minuses = [...pseudo, minusSign].map((x) => `\\${x}`).join('');
    add(`^([${minuses}])?(.*)`);
    for (const prefix of prefixes) {
      if (prefix) add(`^([${minuses}])?(${prefix.split('').map(escapeRegExp).join('?')}?)`);
    }
  }
  for (const postfix of postfixes) {
    if (postfix) add(`${postfix.split('').map(escapeRegExp).join('?')}?$`);
    add(`${escapeRegExp(postfix)}$`);
    add(
      postfix &&
        `(${postfix
          .split('')
          .map(escapeRegExp)
          .reduce((acc, _, i, arr) => `${acc}|${arr.slice(0, i + 1).join('')}`)})$`,
    );
  }
  add('');
  add(String.raw`^\d+`);
  add(String.raw`\d+$`);
  // generateMaskExpression
  for (const ds of ['.', ',']) {
    for (const ts of ['', ' ', NBSP, ds === '.' ? ',' : '.', '_']) {
      for (const mfd of [0, 2, Infinity]) {
        for (const [minusSign, min] of [[MINUS, -1], [HYPHEN, -1], [MINUS, 0]]) {
          for (const [prefix, postfix] of [['', ''], ['$', ''], ['', ' \u20BD'], ['USD ', ' %'], [MINUS, ''], ['-', '']]) {
            const minusPseudoSigns = PSEUDO_MINUSES.filter((x) => x !== minusSign);
            const dps = ['.', ',', '\u0431', '\u044E'].filter((x) => x !== ds);
            const computedPrefix = min < 0 && [minusSign, ...minusPseudoSigns].includes(prefix) ? '' : allOptional(prefix);
            const digit = String.raw`\d`;
            const optionalMinus = min < 0 ? `[${minusSign}${minusPseudoSigns.map((x) => `\\${x}`).join('')}]?` : '';
            const integerPart = ts ? `[${digit}${escapeRegExp(ts).replaceAll(/\s/g, String.raw`\s`)}]*` : `[${digit}]*`;
            const precisionPart = Number.isFinite(mfd) ? mfd : '';
            const decimalPart =
              mfd > 0 ? `([${escapeRegExp(ds)}${dps.map(escapeRegExp).join('')}]${digit}{0,${precisionPart}})?` : '';
            const computedPostfix = allOptional(postfix);
            const beginning = `(${optionalMinus}${computedPrefix}|${computedPrefix}${optionalMinus})`;
            add(`^${beginning}${integerPart}${decimalPart}${computedPostfix}$`);
          }
        }
      }
    }
  }
  // Dates and times.
  for (const dateSeparator of ['.', '/', '-']) {
    for (const rangeSeparator of ['', `${NBSP}${EN}${NBSP}`, '~']) {
      add(String.raw`[^\d${escapeRegExp(dateSeparator)}${rangeSeparator}]`, 'g');
    }
    const pseudo = [EN, EM, HYPHEN, MINUS].filter((x) => x !== dateSeparator);
    add(`[${pseudo.join('')}]`, 'gi');
  }
  add(String.raw`[^\d${[':', '.'].map(escapeRegExp).join('')}]+`);
  add('[:.]$');
  add('[:]$');
  add('\uFF1A', 'g');
  for (const [am, pm] of [['AM', 'PM'], ['am', 'pm'], ['a.m.', 'p.m.'], ['\u5348\u524D', '\u5348\u5F8C']]) {
    const uniqueChars = [...new Set([...am, ...pm])].map(escapeRegExp).join('');
    add(`[${NBSP}${uniqueChars}]+$`, 'gi');
    add(`${NBSP}(?:${escapeRegExp(am)}|${escapeRegExp(pm)})$`, 'gi');
    add(`^[${escapeRegExp(am[0])}${escapeRegExp(pm[0])}]$`, 'i');
    for (let i = 0; i < am.length; i++) add(`[${am[i]}${escapeRegExp(pm[i])}]`, 'i');
  }
  return out;
}

function maskitoInputs() {
  return [
    '', '0', '1', '12', '123', '1234', '12345', '123456', '1234567', '12345678', '-1', '−1', '+1', '1.5', '1,5', '1 000', '1\u00A0000',
    '1\u2009000', '1.000,50', '1,000.50', '0.', '.5', ',5', '00', '007', '-0', '-.5', '1e5', 'abc', 'a1b2', '12/34', '12/34/5678',
    '31.12.2024', '2024-12-31', '23:59', '23:59:59.999', '12:5', '+7 (999) 123-45-67', '+1-800-555-0199', '$100', '100$', '€ 1',
    '\uFF11\uFF12\uFF13', '\uFF0E', '\u3000', '１２.３４', 'ab cd', '  12  ', '\t1', '1\n2', 'a\u{1F600}1', '\uD83D', '\uDE001',
    'ΣΊΣΥΦΟΣ', 'straße', '{name} has {count} items', 'key_name-1', '[..]', './x/**/*.json', '—', '–', '‐', '‒', '−5', '٣', '۳',
    'AM', 'PM', 'am', 'pm', '12:00 AM', '12:00 pm', 'mm/dd/yyyy', 'dd.mm.yyyy', 'HH:MM', '1_000', "1'000", '1 234,5', '9'.repeat(20),
  ];
}

// Mostly valid patterns over a small alphabet, with inputs over the same
// alphabet, so that matching, backtracking, captures, backreferences,
// lookarounds and case folding are exercised deeply rather than the parser.
//
// A pattern with a modifier group also gets a twin: the same pattern with
// every flag applied by hand (case-folded characters and classes written out
// as explicit sets, `.`, `^` and `$` written for the flags in force) and no
// modifier groups, compiled without i, m and s. V8 13.6 mishandles the i flag
// inside modifier groups (see the crate docs); its result for the twin is the
// reference when jsre and V8 disagree on the original.
const DENSE_TEMPLATES = TEMPLATES.concat(['$<x>', '$<y>', '[$<x>|$<y>]', '$<x>$1', '$<y>$<x>$2']);

function makeDenseGen(rng) {
  const int = (lo, hi) => lo + Math.floor(rng() * (hi - lo + 1));
  const pick = (a) => a[Math.floor(rng() * a.length)];
  const chance = (p) => rng() < p;
  // [pattern text, code unit]
  const LITS = [
    ['a', 0x61], ['a', 0x61], ['b', 0x62], ['b', 0x62], ['c', 0x63], ['A', 0x41], ['B', 0x42], [' ', 0x20], ['s', 0x73], ['S', 0x53],
    ['k', 0x6b], ['K', 0x4b], ['1', 0x31], ['\\n', 0x0a], ['ß', 0xdf], ['ſ', 0x17f], ['\\u212A', 0x212a], ['σ', 0x3c3],
    ['Σ', 0x3a3], ['ς', 0x3c2], ['é', 0xe9], ['É', 0xc9], ['\\uD83D', 0xd83d], ['\\uDE00', 0xde00], ['-', 0x2d],
    ['Ÿ', 0x178], ['ÿ', 0xff], ['µ', 0xb5], ['Μ', 0x39c],
  ];
  const SETS = [
    '[ab]', '[^a]', '[a-c]', '[^ab]', '\\d', '\\w', '\\W', '\\s', '\\S', '.', '[\\s\\S]', '[^]', '[]', '[A-Z]', '[a-z]', '[k]', '[^k]',
    '[ß]', '[\\u017F]', '[σ]', '[\\uD83D\\uDE00]', '[\\b]', '[\\w-]', '[^\\W]', '[à-ÿ]', '[Ā-ſ]',
    '[\\u0178]', '[^\\u0178]', '[\\u039C]',
  ];
  const ANCH = ['^', '$', '\\b', '\\B'];
  const QUANT = ['*', '+', '?', '*?', '+?', '??', '{0,2}', '{2}', '{1,3}?', '{2,}', '{0}', '{0,1}', '{1}', '{2,3}', '{0,}?'];
  const OPEN = [
    '(', '(', '(', '(?:', '(?:', '(?<x>', '(?<y>', '(?=', '(?!', '(?<=', '(?<!', '(?i:', '(?-i:', '(?m:', '(?s:', '(?i-s:',
  ];
  const MODIFIERS = { '(?i:': { i: true }, '(?-i:': { i: false }, '(?m:': { m: true }, '(?s:': { s: true }, '(?i-s:': { i: true, s: false } };
  const ALPHA = [
    'a', 'a', 'a', 'b', 'b', 'c', 'A', 'B', ' ', '\n', 's', 'S', 'k', 'K', 'K', '1', 'ß', 'ſ', 'σ', 'Σ', 'ς',
    'é', 'É', '\uD83D', '\uDE00', '-', 'Ÿ', 'ÿ', 'µ', 'Μ',
  ];
  let groups = 0;
  let modifiers = false;

  function atom(depth, fl) {
    const r = rng();
    if (r < 0.4) {
      const [text, unit] = pick(LITS);
      return { p: text, t: fl.i ? unitsText(closedUnit(unit), false) : text, kind: 'char' };
    }
    if (r < 0.58) {
      const text = pick(SETS);
      return { p: text, t: flatSet(text, fl), kind: 'set' };
    }
    if (r < 0.66) {
      const text = pick(ANCH);
      const lt = '[^\\n\\r\\u2028\\u2029]';
      const t = text === '^' ? (fl.m ? `(?<!${lt})` : '(?<![\\s\\S])') : text === '$' ? (fl.m ? `(?!${lt})` : '(?![\\s\\S])') : text;
      return { p: text, t, kind: 'assert' };
    }
    if (r < 0.74) {
      if (chance(0.25)) {
        // `\k<x>` is a backreference only if the pattern has named groups,
        // which is known at the end: the twin gets a marker until then.
        const name = pick(['x', 'y']);
        return { p: `\\k<${name}>`, t: `\uE000${name}${fl.i ? 'i' : 'n'}\uE001`, kind: 'named-ref' };
      }
      const text = '\\' + int(1, Math.max(1, Math.min(groups + 1, 4)));
      return { p: text, t: fl.i ? `(?i:${text})` : text, kind: 'backref' };
    }
    if (depth < 3) {
      if (chance(0.08)) {
        // Duplicate names in different alternatives.
        groups += 2;
        const a = alt(depth + 1, fl);
        const b = alt(depth + 1, fl);
        return { p: `(?:(?<x>${a.p})|(?<x>${b.p}))`, t: `(?:(?<x>${a.t})|(?<x>${b.t}))`, kind: 'group' };
      }
      const open = pick(OPEN);
      if (open === '(' || open.startsWith('(?<x') || open.startsWith('(?<y')) groups++;
      const mod = MODIFIERS[open];
      if (mod) modifiers = true;
      const body = alt(depth + 1, mod ? { ...fl, ...mod } : fl);
      const kind = open.startsWith('(?<=') || open.startsWith('(?<!') ? 'lookbehind' : 'group';
      return { p: open + body.p + ')', t: (mod ? '(?:' : open) + body.t + ')', kind };
    }
    const [text, unit] = pick(LITS);
    return { p: text, t: fl.i ? unitsText(closedUnit(unit), false) : text, kind: 'char' };
  }

  function term(depth, fl) {
    const a = atom(depth, fl);
    if (!chance(0.4) || a.kind === 'assert' || a.kind === 'lookbehind') return a;
    const q = pick(QUANT);
    return { p: a.p + q, t: a.t + q, kind: 'quantified' };
  }

  function seq(depth, fl) {
    const n = int(depth === 0 ? 1 : 0, depth === 0 ? 5 : 3);
    let p = '';
    let t = '';
    let prev = null;
    for (let i = 0; i < n; i++) {
      const x = term(depth, fl);
      // `\1` then `1` would read as `\11`.
      if (prev === 'backref' && /^[0-9]/.test(x.p)) {
        p += '(?:)';
        t += '(?:)';
      }
      p += x.p;
      t += x.t;
      prev = x.kind;
    }
    return { p, t };
  }

  function alt(depth, fl) {
    const first = seq(depth, fl);
    let { p, t } = first;
    while (chance(0.25)) {
      const x = seq(depth, fl);
      p += '|' + x.p;
      t += '|' + x.t;
    }
    return { p, t };
  }

  function nested(p) {
    let depth = 0;
    let deep = 0;
    let count = 0;
    for (let i = 0; i < p.length; i++) {
      if (p[i] === '\\') {
        i++;
        continue;
      }
      if (p[i] === '(') depth++;
      if (p[i] === ')') depth--;
      if ('*+{'.includes(p[i])) {
        count++;
        if (depth > 0) deep++;
      }
    }
    return deep > 0 && count >= 2;
  }

  function genCase(id) {
    groups = 0;
    modifiers = false;
    let f = '';
    for (const c of ['g', 'i', 'm', 's', 'y']) if (chance(c === 'i' ? 0.45 : c === 'g' ? 0.4 : 0.2)) f += c;
    const { p, t } = alt(0, { i: f.includes('i'), m: f.includes('m'), s: f.includes('s') });
    const isNested = nested(p);
    const inputs = [];
    for (let i = 0; i < 3; i++) {
      // Now and then a long input, where backtracking cannot blow up.
      const n = isNested ? int(0, 9) : chance(0.05) ? int(30, 120) : int(0, 14);
      let s = '';
      for (let j = 0; j < n; j++) s += pick(ALPHA);
      inputs.push(s);
    }
    const len = inputs[0].length;
    const li = [int(0, 2), int(0, len + 1), len, len + 1];
    const tpl = [pick(DENSE_TEMPLATES), pick(DENSE_TEMPLATES) + pick(DENSE_TEMPLATES)];
    const c = { id, p: toUnits(p), f, inputs: inputs.map(toUnits), li, tpl: tpl.map(toUnits) };
    if (modifiers) {
      const named = p.includes('(?<x>') || p.includes('(?<y>');
      const twin = t.replace(/\uE000([xy])([in])\uE001/g, (_, name, i) => {
        if (named) return i === 'i' ? `(?i:\\k<${name}>)` : `\\k<${name}>`;
        // An identity escape: the literal text `k<name>`.
        if (i === 'n') return `k<${name}>`;
        const fold = (ch) => unitsText(closedUnit(ch.charCodeAt(0)), false);
        return `${fold('k')}<${fold(name)}>`;
      });
      c.twin = { p: toUnits(twin), f: f.replace(/[ims]/g, '') };
    }
    return c;
  }

  return { genCase };
}

// Valid patterns with the u flag over a small alphabet: astral characters,
// lone surrogates, characters that fold together only in Unicode mode, and
// property escapes, in groups, lookarounds, back references and loops.
function makeUnicodeDenseGen(rng) {
  const int = (lo, hi) => lo + Math.floor(rng() * (hi - lo + 1));
  const pick = (a) => a[Math.floor(rng() * a.length)];
  const chance = (p) => rng() < p;
  const LITS = [
    'a', 'a', 'b', 'k', 'K', 's', 'S', '\\u017F', '\\u212A', '\\u00DF', '\\u1E9E', 'i', 'I', '\\u0130', '\\u0131', '\\u03C3', '\\u03C2',
    '\\u0390', '\\u1FD3', '\\u{1F600}', '\u{1F600}', '\\u{1F601}', '\\u{10400}', '\u{10428}', '\\uD83D', '\\uDE00', '\\uD83D\\uDE00',
    '\\u{D83D}\\uDE00', ' ', '-', '\\n', '1', '\\u{1F3FB}',
  ];
  const SETS = [
    '.', '[^]', '[\\s\\S]', '\\w', '\\W', '\\d', '\\D', '\\s', '\\S', '[^a]', '[ab]', '[a-z]', '[\\u{1F600}-\\u{1F64F}]', '[^\\u{1F600}]',
    '[\\uD83D\\uDE00]', '[\\uD83D]', '[\\uDE00]', '[\\uD800-\\uDFFF]', '[^\\uD800-\\uDFFF]', '\\p{L}', '\\p{Lu}', '\\p{Ll}', '\\P{Lu}',
    '\\P{L}', '\\p{N}', '\\p{M}', '\\p{Extended_Pictographic}', '\\p{Emoji_Modifier}', '[\\p{L}\\p{N}]', '[^\\p{L}\\p{N}_]',
    '[\\p{Extended_Pictographic}\\p{Emoji_Modifier}\\uFE0F\\u200D]', '\\p{sc=Deseret}', '[^\\P{Lu}]', '[\\P{Lu}]', '[\\w-]', '[\u017Fk]',
    '[^\\W]', '[\\u{10400}-\\u{1044F}]',
  ];
  const ANCH = ['^', '$', '\\b', '\\B'];
  const QUANT = ['*', '+', '?', '*?', '+?', '??', '{0,2}', '{2}', '{1,3}?', '{2,}', '{0}', '{1}'];
  const OPEN = ['(', '(', '(?:', '(?:', '(?<x>', '(?=', '(?!', '(?<=', '(?<!', '(?<=', '(?<!'];
  const ALPHA = [
    'a', 'a', 'b', 'k', 'K', 's', 'S', '\u017F', '\u212A', '\u00DF', '\u1E9E', 'i', 'I', '\u0130', '\u0131', '\u03C3', '\u03C2',
    '\u03A3', '\u0390', '\u1FD3', '\u{1F600}', '\u{1F600}', '\u{1F601}', '\u{10400}', '\u{10428}', '\uD83D', '\uDE00', '\uDBFF',
    ' ', '-', '\n', '1', '\u{1F3FB}', '\uFE0F', 'A', '_', '\u{1D400}',
  ];
  let groups = 0;
  let named = false;
  function atom(depth) {
    const r = rng();
    if (r < 0.38) return { p: pick(LITS), kind: 'char' };
    if (r < 0.6) return { p: pick(SETS), kind: 'set' };
    if (r < 0.67) return { p: pick(ANCH), kind: 'assert' };
    if (r < 0.73 && groups > 0) return { p: named && chance(0.2) ? '\\k<x>' : '\\' + int(1, Math.min(groups, 3)), kind: 'backref' };
    if (depth < 3) {
      let open = pick(OPEN);
      if (open === '(?<x>' && named) open = '(';
      if (open === '(?<x>') named = true;
      if (open === '(' || open === '(?<x>') groups++;
      const look = open.startsWith('(?=') || open.startsWith('(?!') || open.startsWith('(?<=') || open.startsWith('(?<!');
      return { p: open + alt(depth + 1) + ')', kind: look ? 'look' : 'group' };
    }
    return { p: pick(LITS), kind: 'char' };
  }
  function term(depth) {
    const a = atom(depth);
    if (!chance(0.4) || a.kind === 'assert' || a.kind === 'look') return a;
    return { p: a.p + pick(QUANT), kind: 'quantified' };
  }
  function seq(depth) {
    const n = int(depth === 0 ? 1 : 0, depth === 0 ? 5 : 3);
    let p = '';
    let prev = null;
    for (let i = 0; i < n; i++) {
      const x = term(depth);
      if (prev === 'backref' && /^[0-9]/.test(x.p)) p += '(?:)';
      p += x.p;
      prev = x.kind;
    }
    return p;
  }
  function alt(depth) {
    let p = seq(depth);
    while (chance(0.25)) p += '|' + seq(depth);
    return p;
  }
  function nested(p) {
    let depth = 0;
    let deep = 0;
    let count = 0;
    for (let i = 0; i < p.length; i++) {
      if (p[i] === '\\') {
        i++;
        continue;
      }
      if (p[i] === '(') depth++;
      if (p[i] === ')') depth--;
      if ('*+{'.includes(p[i])) {
        count++;
        if (depth > 0) deep++;
      }
    }
    return deep > 0 && count >= 2;
  }
  function genCase(id) {
    groups = 0;
    named = false;
    let f = 'u';
    for (const c of ['g', 'i', 'm', 's', 'y']) if (chance(c === 'i' ? 0.45 : c === 'g' ? 0.4 : 0.2)) f += c;
    const p = alt(0);
    const isNested = nested(p);
    const inputs = [];
    for (let i = 0; i < 3; i++) {
      const n = isNested ? int(0, 9) : chance(0.05) ? int(30, 120) : int(0, 14);
      let s = '';
      for (let j = 0; j < n; j++) s += pick(ALPHA);
      inputs.push(s);
    }
    const len = inputs[0].length;
    const li = [int(0, 2), int(0, len + 1), len, len + 1];
    const tpl = [pick(DENSE_TEMPLATES), pick(DENSE_TEMPLATES) + pick(DENSE_TEMPLATES)];
    return { id, p: toUnits(p), f, inputs: inputs.map(toUnits), li, tpl: tpl.map(toUnits) };
  }
  return { genCase };
}

// V8's non-Unicode Canonicalize (ES2025 22.2.2.7.3) and the sets it implies.
function canonicalize(u) {
  const s = String.fromCharCode(u).toUpperCase();
  if (s.length !== 1) return u;
  const v = s.charCodeAt(0);
  if (u >= 128 && v < 128) return u;
  return v;
}

let caseClasses = null;
function equivalents(u) {
  if (caseClasses === null) {
    caseClasses = new Map();
    for (let x = 0; x < 0x10000; x++) {
      const k = canonicalize(x);
      if (!caseClasses.has(k)) caseClasses.set(k, []);
      caseClasses.get(k).push(x);
    }
  }
  return caseClasses.get(canonicalize(u));
}

function closedUnit(u) {
  const set = new Uint8Array(0x10000);
  for (const v of equivalents(u)) set[v] = 1;
  return set;
}

// The units a class (or class escape) matches without flags, closed under
// Canonicalize: what it matches under the i flag, before inversion.
const closedCache = new Map();
function closedClass(contents) {
  if (closedCache.has(contents)) return closedCache.get(contents);
  const re = new RegExp(`^(?:${contents})$`);
  const set = new Uint8Array(0x10000);
  for (let u = 0; u < 0x10000; u++) {
    if (re.test(String.fromCharCode(u))) for (const v of equivalents(u)) set[v] = 1;
  }
  closedCache.set(contents, set);
  return set;
}

function unitsText(set, invert) {
  const hex = (u) => '\\u' + u.toString(16).padStart(4, '0');
  let out = '[';
  for (let u = 0; u < 0x10000; u++) {
    if (!set[u] === !invert) continue;
    let v = u;
    while (v + 1 < 0x10000 && !set[v + 1] !== !invert) v++;
    out += v === u ? hex(u) : hex(u) + '-' + hex(v);
    u = v;
  }
  return out + ']';
}

function flatSet(text, fl) {
  if (text === '.') return fl.s ? '[^]' : '.';
  if (!fl.i) return text;
  const invert = text.startsWith('[^');
  return unitsText(closedClass(invert ? '[' + text.slice(2) : text), invert);
}

// String patterns: `replace`, `replaceAll` and `split` with a string, over
// inputs where the pattern occurs, overlaps itself, is empty or is absent.
function makeStrGen(rng) {
  const int = (lo, hi) => lo + Math.floor(rng() * (hi - lo + 1));
  const pick = (a) => a[Math.floor(rng() * a.length)];
  const ALPHA = ['a', 'a', 'b', '$', '-', ' ', '\uD83D', '\uDE00', '\u00DF', '&', "'", '`', '<', '>', '1'];
  const TPL = TEMPLATES.concat(['$&$&', "$'$`", '', 'x', '$<', '$<a>', '$1$2', '$$&', '$0$', '$`-$\'']);
  function genCase(id) {
    let s = '';
    const n = int(0, 16);
    for (let i = 0; i < n; i++) s += pick(ALPHA);
    if (rng() < 0.2) s = pick(JUNK);
    const pats = [''];
    for (let k = 0; k < 4; k++) {
      const r = rng();
      if (r < 0.6 && s.length) {
        const a = int(0, s.length - 1);
        pats.push(s.slice(a, a + int(1, 3)));
      } else if (r < 0.8) pats.push(pick(['aa', 'aaa', 'ab', 'ba', '$', '-']));
      else pats.push(pick(ALPHA) + pick(ALPHA));
    }
    const tpl = [pick(TPL), pick(TPL) + pick(TPL)];
    return { id, mode: 'str', s: toUnits(s), pats: pats.map(toUnits), tpl: tpl.map(toUnits) };
  }
  return { genCase };
}

// Case-insensitive classes of ranges across the BMP, scanned over every
// code unit (the `bmp` check covers single characters).
function makeClassGen(rng) {
  const int = (lo, hi) => lo + Math.floor(rng() * (hi - lo + 1));
  const pick = (a) => a[Math.floor(rng() * a.length)];
  // Blocks with case pairs, and the whole BMP.
  const AREAS = [
    [0x41, 0x24f], [0x370, 0x52f], [0x1e00, 0x1fff], [0x2c00, 0x2d2f], [0xa640, 0xa7ff], [0xff00, 0xff5f], [0x10a0, 0x10ff],
    [0x13a0, 0x13ff], [0xab70, 0xabbf], [0x2100, 0x218f], [0x24b0, 0x24ff], [0x0, 0xffff],
  ];
  const hex = (u) => '\\u' + u.toString(16).padStart(4, '0');
  function genCase(id) {
    let body = '';
    const n = int(1, 3);
    for (let i = 0; i < n; i++) {
      const [lo, hi] = pick(AREAS);
      const a = int(lo, hi);
      const width = pick([0, 0, 1, 2, 5, 30, 200, 2000]);
      const b = Math.min(0xffff, a + width);
      body += a === b ? hex(a) : hex(a) + '-' + hex(b);
    }
    const p = (rng() < 0.3 ? '[^' : '[') + body + ']';
    return { id, mode: 'scan', p: toUnits(p), f: rng() < 0.9 ? 'gi' : 'g' };
  }
  return { genCase };
}

function main() {
  const [cmd, a1, a2] = process.argv.slice(2);
  const out = [];
  const write = () => process.stdout.write(out.join('\n') + (out.length ? '\n' : ''));
  const gens = {
    random: makeGen,
    dense: makeDenseGen,
    str: makeStrGen,
    classes: makeClassGen,
    unicode: (rng) => makeGen(rng, true),
    udense: makeUnicodeDenseGen,
  };
  if (gens[cmd]) {
    const count = Number(a1 || 1000);
    const seed = Number(a2 || 1);
    const rng = mulberry32(seed);
    const g = gens[cmd](rng);
    const prefix = cmd[0];
    for (let i = 0; i < count; i++) {
      out.push(JSON.stringify(g.genCase(`${prefix}${seed}-${i}`)));
      if (out.length >= 2000) {
        write();
        out.length = 0;
      }
    }
    write();
  } else if (cmd === 'fixed') {
    fixedCases().forEach((c, i) => {
      const len = c.inputs[0].length;
      out.push(
        JSON.stringify({
          id: `f${i}`,
          p: toUnits(c.p),
          f: c.f,
          inputs: c.inputs.map(toUnits),
          li: [0, 1, len, len + 1],
          tpl: c.tpl.map(toUnits),
        }),
      );
    });
    write();
  } else if (cmd === 'maskito') {
    const { found, dynamic, fileCount } = maskitoCases();
    const inputs = maskitoInputs();
    const seen = new Set();
    const pats = [];
    for (const r of found) {
      const k = r.p + '/' + r.f;
      if (seen.has(k)) continue;
      seen.add(k);
      pats.push(r);
    }
    for (const [p, f] of maskitoDynamicPatterns()) {
      const k = p + '/' + f;
      if (seen.has(k)) continue;
      seen.add(k);
      pats.push({ p, f, from: 'dynamic' });
    }
    process.stderr.write(
      `maskito: ${fileCount} files, ${found.length} regex occurrences, ${seen.size} distinct patterns (with ${dynamic.length} dynamic constructors filled in)\n`,
    );
    if (a1 === 'list') {
      process.stderr.write(JSON.stringify({ found: found.map((r) => `/${r.p}/${r.f}`), dynamic }, null, 1) + '\n');
    }
    let id = 0;
    for (const r of pats) {
      // Every pattern on every input, in groups of 8 inputs per case.
      for (let k = 0; k < inputs.length; k += 8) {
        const chunk = inputs.slice(k, k + 8);
        for (const f of [r.f, r.f.includes('g') ? r.f.replace('g', '') : r.f + 'g']) {
          const len = chunk[0].length;
          out.push(
            JSON.stringify({
              id: `m${id++}`,
              p: toUnits(r.p),
              f,
              inputs: chunk.map(toUnits),
              li: [0, 1, len, len + 1],
              tpl: ['$&', '$1$2'].map(toUnits),
            }),
          );
        }
      }
    }
    write();
  } else {
    process.stderr.write('usage: gen.js random|dense|str|classes|unicode|udense <count> <seed> | fixed | maskito [list]\n');
    process.exit(2);
  }
}

main();
