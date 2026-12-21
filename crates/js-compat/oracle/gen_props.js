// Generates src/jsre/unicode_props.rs from the running V8: the code points of
// every property `\p{...}` takes with the `u` flag (General_Category values,
// the binary properties, Script and Script_Extensions values) under every name
// V8 accepts, and the case folding of Unicode mode. Each set is read from what
// V8 matches; each name is kept only when V8 accepts it in that place. Run
// `cargo fmt` afterwards.
//
// Unicode mode matches case-insensitively by simple case folding: two code
// points match when they fold to the same one. FOLD maps each code point that
// matches another one to a representative of its class (the smallest member),
// read from what `/c/giu` matches over every code point that changes under
// case mapping or folding, and checked by matching each pair back.
'use strict';
const fs = require('fs');
const path = require('path');

const GC = [
  ['Other', 'C'],
  ['Control', 'Cc', 'cntrl'],
  ['Format', 'Cf'],
  ['Unassigned', 'Cn'],
  ['Private_Use', 'Co'],
  ['Surrogate', 'Cs'],
  ['Letter', 'L'],
  ['Cased_Letter', 'LC'],
  ['Lowercase_Letter', 'Ll'],
  ['Modifier_Letter', 'Lm'],
  ['Other_Letter', 'Lo'],
  ['Titlecase_Letter', 'Lt'],
  ['Uppercase_Letter', 'Lu'],
  ['Mark', 'M', 'Combining_Mark'],
  ['Spacing_Mark', 'Mc'],
  ['Enclosing_Mark', 'Me'],
  ['Nonspacing_Mark', 'Mn'],
  ['Number', 'N'],
  ['Decimal_Number', 'Nd', 'digit'],
  ['Letter_Number', 'Nl'],
  ['Other_Number', 'No'],
  ['Punctuation', 'P', 'punct'],
  ['Connector_Punctuation', 'Pc'],
  ['Dash_Punctuation', 'Pd'],
  ['Close_Punctuation', 'Pe'],
  ['Final_Punctuation', 'Pf'],
  ['Initial_Punctuation', 'Pi'],
  ['Other_Punctuation', 'Po'],
  ['Open_Punctuation', 'Ps'],
  ['Symbol', 'S'],
  ['Currency_Symbol', 'Sc'],
  ['Modifier_Symbol', 'Sk'],
  ['Math_Symbol', 'Sm'],
  ['Other_Symbol', 'So'],
  ['Separator', 'Z'],
  ['Line_Separator', 'Zl'],
  ['Paragraph_Separator', 'Zp'],
  ['Space_Separator', 'Zs'],
];
const SCRIPTS = [
  ['Adlam', 'Adlm'],
  ['Caucasian_Albanian', 'Aghb'],
  ['Ahom'],
  ['Arabic', 'Arab'],
  ['Imperial_Aramaic', 'Armi'],
  ['Armenian', 'Armn'],
  ['Avestan', 'Avst'],
  ['Balinese', 'Bali'],
  ['Bamum', 'Bamu'],
  ['Bassa_Vah', 'Bass'],
  ['Batak', 'Batk'],
  ['Bengali', 'Beng'],
  ['Bhaiksuki', 'Bhks'],
  ['Bopomofo', 'Bopo'],
  ['Brahmi', 'Brah'],
  ['Braille', 'Brai'],
  ['Buginese', 'Bugi'],
  ['Buhid', 'Buhd'],
  ['Chakma', 'Cakm'],
  ['Canadian_Aboriginal', 'Cans'],
  ['Carian', 'Cari'],
  ['Cham'],
  ['Cherokee', 'Cher'],
  ['Chorasmian', 'Chrs'],
  ['Coptic', 'Copt', 'Qaac'],
  ['Cypro_Minoan', 'Cpmn'],
  ['Cypriot', 'Cprt'],
  ['Cyrillic', 'Cyrl'],
  ['Devanagari', 'Deva'],
  ['Dives_Akuru', 'Diak'],
  ['Dogra', 'Dogr'],
  ['Deseret', 'Dsrt'],
  ['Duployan', 'Dupl'],
  ['Egyptian_Hieroglyphs', 'Egyp'],
  ['Elbasan', 'Elba'],
  ['Elymaic', 'Elym'],
  ['Ethiopic', 'Ethi'],
  ['Garay', 'Gara'],
  ['Georgian', 'Geor'],
  ['Glagolitic', 'Glag'],
  ['Gunjala_Gondi', 'Gong'],
  ['Masaram_Gondi', 'Gonm'],
  ['Gothic', 'Goth'],
  ['Grantha', 'Gran'],
  ['Greek', 'Grek'],
  ['Gujarati', 'Gujr'],
  ['Gurung_Khema', 'Gukh'],
  ['Gurmukhi', 'Guru'],
  ['Hangul', 'Hang'],
  ['Han', 'Hani'],
  ['Hanunoo', 'Hano'],
  ['Hatran', 'Hatr'],
  ['Hebrew', 'Hebr'],
  ['Hiragana', 'Hira'],
  ['Anatolian_Hieroglyphs', 'Hluw'],
  ['Pahawh_Hmong', 'Hmng'],
  ['Nyiakeng_Puachue_Hmong', 'Hmnp'],
  ['Katakana_Or_Hiragana', 'Hrkt'],
  ['Old_Hungarian', 'Hung'],
  ['Old_Italic', 'Ital'],
  ['Javanese', 'Java'],
  ['Kayah_Li', 'Kali'],
  ['Katakana', 'Kana'],
  ['Kawi'],
  ['Kharoshthi', 'Khar'],
  ['Khmer', 'Khmr'],
  ['Khojki', 'Khoj'],
  ['Khitan_Small_Script', 'Kits'],
  ['Kannada', 'Knda'],
  ['Kirat_Rai', 'Krai'],
  ['Kaithi', 'Kthi'],
  ['Tai_Tham', 'Lana'],
  ['Lao', 'Laoo'],
  ['Latin', 'Latn'],
  ['Lepcha', 'Lepc'],
  ['Limbu', 'Limb'],
  ['Linear_A', 'Lina'],
  ['Linear_B', 'Linb'],
  ['Lisu'],
  ['Lycian', 'Lyci'],
  ['Lydian', 'Lydi'],
  ['Mahajani', 'Mahj'],
  ['Makasar', 'Maka'],
  ['Mandaic', 'Mand'],
  ['Manichaean', 'Mani'],
  ['Marchen', 'Marc'],
  ['Medefaidrin', 'Medf'],
  ['Mende_Kikakui', 'Mend'],
  ['Meroitic_Cursive', 'Merc'],
  ['Meroitic_Hieroglyphs', 'Mero'],
  ['Malayalam', 'Mlym'],
  ['Modi'],
  ['Mongolian', 'Mong'],
  ['Mro', 'Mroo'],
  ['Meetei_Mayek', 'Mtei'],
  ['Multani', 'Mult'],
  ['Myanmar', 'Mymr'],
  ['Nag_Mundari', 'Nagm'],
  ['Nandinagari', 'Nand'],
  ['Old_North_Arabian', 'Narb'],
  ['Nabataean', 'Nbat'],
  ['Newa'],
  ['Nko', 'Nkoo'],
  ['Nushu', 'Nshu'],
  ['Ogham', 'Ogam'],
  ['Ol_Chiki', 'Olck'],
  ['Ol_Onal', 'Onao'],
  ['Old_Turkic', 'Orkh'],
  ['Oriya', 'Orya'],
  ['Osage', 'Osge'],
  ['Osmanya', 'Osma'],
  ['Old_Uyghur', 'Ougr'],
  ['Palmyrene', 'Palm'],
  ['Pau_Cin_Hau', 'Pauc'],
  ['Old_Permic', 'Perm'],
  ['Phags_Pa', 'Phag'],
  ['Inscriptional_Pahlavi', 'Phli'],
  ['Psalter_Pahlavi', 'Phlp'],
  ['Phoenician', 'Phnx'],
  ['Miao', 'Plrd'],
  ['Inscriptional_Parthian', 'Prti'],
  ['Rejang', 'Rjng'],
  ['Hanifi_Rohingya', 'Rohg'],
  ['Runic', 'Runr'],
  ['Samaritan', 'Samr'],
  ['Old_South_Arabian', 'Sarb'],
  ['Saurashtra', 'Saur'],
  ['SignWriting', 'Sgnw'],
  ['Shavian', 'Shaw'],
  ['Sharada', 'Shrd'],
  ['Siddham', 'Sidd'],
  ['Khudawadi', 'Sind'],
  ['Sinhala', 'Sinh'],
  ['Sogdian', 'Sogd'],
  ['Old_Sogdian', 'Sogo'],
  ['Sora_Sompeng', 'Sora'],
  ['Soyombo', 'Soyo'],
  ['Sundanese', 'Sund'],
  ['Sunuwar', 'Sunu'],
  ['Syloti_Nagri', 'Sylo'],
  ['Syriac', 'Syrc'],
  ['Tagbanwa', 'Tagb'],
  ['Takri', 'Takr'],
  ['Tai_Le', 'Tale'],
  ['New_Tai_Lue', 'Talu'],
  ['Tamil', 'Taml'],
  ['Tangut', 'Tang'],
  ['Tai_Viet', 'Tavt'],
  ['Telugu', 'Telu'],
  ['Tifinagh', 'Tfng'],
  ['Tagalog', 'Tglg'],
  ['Thaana', 'Thaa'],
  ['Thai'],
  ['Tibetan', 'Tibt'],
  ['Tirhuta', 'Tirh'],
  ['Tangsa', 'Tnsa'],
  ['Todhri', 'Todr'],
  ['Toto'],
  ['Tulu_Tigalari', 'Tutg'],
  ['Ugaritic', 'Ugar'],
  ['Vai', 'Vaii'],
  ['Vithkuqi', 'Vith'],
  ['Warang_Citi', 'Wara'],
  ['Wancho', 'Wcho'],
  ['Old_Persian', 'Xpeo'],
  ['Cuneiform', 'Xsux'],
  ['Yezidi', 'Yezi'],
  ['Yi', 'Yiii'],
  ['Zanabazar_Square', 'Zanb'],
  ['Inherited', 'Zinh', 'Qaai'],
  ['Common', 'Zyyy'],
  ['Unknown', 'Zzzz'],
  ['Beria_Erfe', 'Berf'],
  ['Chisoi', 'Chis'],
  ['Sidetic', 'Sidt'],
  ['Tai_Yo', 'Tayo'],
  ['Tolong_Siki', 'Tols'],
];
const BINARY = [
  ['ASCII_Hex_Digit', 'AHex'],
  ['Alphabetic', 'Alpha'],
  ['Bidi_Control', 'Bidi_C'],
  ['Bidi_Mirrored', 'Bidi_M'],
  ['Cased'],
  ['Case_Ignorable', 'CI'],
  ['Changes_When_Casefolded', 'CWCF'],
  ['Changes_When_Casemapped', 'CWCM'],
  ['Changes_When_NFKC_Casefolded', 'CWKCF'],
  ['Changes_When_Lowercased', 'CWL'],
  ['Changes_When_Titlecased', 'CWT'],
  ['Changes_When_Uppercased', 'CWU'],
  ['Dash'],
  ['Deprecated', 'Dep'],
  ['Default_Ignorable_Code_Point', 'DI'],
  ['Diacritic', 'Dia'],
  ['Emoji_Modifier_Base', 'EBase'],
  ['Emoji_Component', 'EComp'],
  ['Emoji_Modifier', 'EMod'],
  ['Emoji'],
  ['Emoji_Presentation', 'EPres'],
  ['Extender', 'Ext'],
  ['Extended_Pictographic', 'ExtPict'],
  ['Grapheme_Base', 'Gr_Base'],
  ['Grapheme_Extend', 'Gr_Ext'],
  ['Hex_Digit', 'Hex'],
  ['ID_Continue', 'IDC'],
  ['Ideographic', 'Ideo'],
  ['ID_Start', 'IDS'],
  ['IDS_Binary_Operator', 'IDSB'],
  ['IDS_Trinary_Operator', 'IDST'],
  ['Join_Control', 'Join_C'],
  ['Logical_Order_Exception', 'LOE'],
  ['Lowercase', 'Lower'],
  ['Math'],
  ['Noncharacter_Code_Point', 'NChar'],
  ['Pattern_Syntax', 'Pat_Syn'],
  ['Pattern_White_Space', 'Pat_WS'],
  ['Quotation_Mark', 'QMark'],
  ['Radical'],
  ['Regional_Indicator', 'RI'],
  ['Soft_Dotted', 'SD'],
  ['Sentence_Terminal', 'STerm'],
  ['Terminal_Punctuation', 'Term'],
  ['Unified_Ideograph', 'UIdeo'],
  ['Uppercase', 'Upper'],
  ['Variation_Selector', 'VS'],
  ['White_Space', 'WSpace', 'space'],
  ['XID_Continue', 'XIDC'],
  ['XID_Start', 'XIDS'],
  ['Any'],
  ['ASCII'],
  ['Assigned'],
];

const accepts = (src) => {
  try {
    new RegExp(src, 'u');
    return true;
  } catch (e) {
    return false;
  }
};

const BUF = new Array(0x110000);
for (let cp = 0; cp <= 0x10ffff; cp++) BUF[cp] = cp >= 0xd800 && cp <= 0xdfff ? String.fromCharCode(cp) : String.fromCodePoint(cp);

function rangesOf(src) {
  const re = new RegExp('^' + src + '$', 'u');
  const r = [];
  let s = -1;
  for (let cp = 0; cp <= 0x110000; cp++) {
    const ok = cp <= 0x10ffff && re.test(BUF[cp]);
    if (ok) {
      if (s < 0) s = cp;
    } else if (s >= 0) {
      r.push([s, cp - 1]);
      s = -1;
    }
  }
  return r;
}

const ident = (name) => name.toUpperCase().replace(/[^A-Z0-9]/g, '_');
const statics = [];
const seen = new Map();
function addSet(prefix, name, ranges) {
  const key = JSON.stringify(ranges);
  if (seen.has(key)) return seen.get(key);
  const id = `${prefix}_${ident(name)}`;
  statics.push([id, ranges]);
  seen.set(key, id);
  return id;
}

let bad = 0;
const fail = (...m) => {
  console.error(...m);
  bad++;
};

// General_Category values: alone and after gc= or General_Category=.
const gcNames = [];
for (const names of GC) {
  const ranges = rangesOf(`\\p{gc=${names[0]}}`);
  const id = addSet('GC', names[0], ranges);
  for (const n of names) {
    for (const form of [n, `gc=${n}`, `General_Category=${n}`]) {
      if (!accepts(`\\p{${form}}`)) fail('not accepted:', form);
    }
    if (JSON.stringify(rangesOf(`\\p{${n}}`)) !== JSON.stringify(ranges)) fail('alias differs:', n);
    gcNames.push([n, id]);
  }
}
const binaryNames = [];
for (const names of BINARY) {
  if (!accepts(`\\p{${names[0]}}`)) {
    fail('binary property not accepted:', names[0]);
    continue;
  }
  const id = addSet('BIN', names[0], rangesOf(`\\p{${names[0]}}`));
  for (const n of names) {
    if (!accepts(`\\p{${n}}`)) fail('not accepted:', n);
    if (accepts(`\\p{gc=${n}}`) || accepts(`\\p{sc=${n}}`)) fail('binary name taken as a value:', n);
    binaryNames.push([n, id]);
  }
}
const scriptNames = [];
const scxNames = [];
const covered = new Uint8Array(0x110000);
for (const names of SCRIPTS) {
  for (const [list, long, short, prefix] of [
    [scriptNames, 'Script', 'sc', 'SC'],
    [scxNames, 'Script_Extensions', 'scx', 'SCX'],
  ]) {
    const valid = names.filter((n) => accepts(`\\p{${short}=${n}}`));
    if (valid.length === 0) continue;
    const ranges = rangesOf(`\\p{${short}=${valid[0]}}`);
    const id = addSet(prefix, names[0], ranges);
    if (short === 'sc') for (const [a, b] of ranges) covered.fill(1, a, b + 1);
    for (const n of valid) {
      if (!accepts(`\\p{${long}=${n}}`)) fail('not accepted:', `${long}=${n}`);
      if (accepts(`\\p{${n}}`) && !gcNames.some(([g]) => g === n) && !binaryNames.some(([b]) => b === n)) fail('script accepted alone:', n);
      if (JSON.stringify(rangesOf(`\\p{${short}=${n}}`)) !== JSON.stringify(ranges)) fail('alias differs:', n);
      list.push([n, id]);
    }
  }
}
const missing = covered.indexOf(0);
if (missing >= 0) fail('no Script value covers', missing.toString(16));

// Simple case folding classes.
const caseful = rangesOf('[\\p{Changes_When_Casemapped}\\p{Changes_When_Casefolded}]').flatMap(([a, b]) =>
  Array.from({ length: b - a + 1 }, (_, i) => a + i),
);
const closed = new RegExp('^[\\p{Changes_When_Casemapped}\\p{Changes_When_Casefolded}]$', 'iu');
const members = [];
for (let cp = 0; cp <= 0x10ffff; cp++) if (closed.test(BUF[cp])) members.push(cp);
const all = members.map((cp) => BUF[cp]).join('\u0000');
const rep = new Map();
for (const cp of members) {
  const re = new RegExp(`\\u{${cp.toString(16)}}`, 'giu');
  const found = [];
  for (const m of all.matchAll(re)) found.push(m[0].codePointAt(0));
  const least = Math.min(...found);
  if (rep.has(cp) && rep.get(cp) !== least) fail('case classes overlap at', cp.toString(16));
  for (const f of found) {
    if (rep.has(f) && rep.get(f) !== least) fail('case classes overlap at', f.toString(16));
    rep.set(f, least);
  }
}
const fold = [...rep].filter(([c, r]) => c !== r).sort((a, b) => a[0] - b[0]);
for (const [c, r] of fold) {
  if (!new RegExp(`^\\u{${r.toString(16)}}$`, 'iu').test(BUF[c])) fail('fold pair does not match', c, r);
  if ((c > 0xffff) !== (r > 0xffff)) fail('fold pair changes length', c, r);
}
if (caseful.length === 0 || fold.length === 0) fail('no case data');
if (bad) {
  console.error(bad, 'problems');
  process.exit(1);
}

const hex = (n) => `0x${n.toString(16).toUpperCase()}`;
const table = (id, ty, rows) => {
  let s = `static ${id}: &[${ty}] = &[\n`;
  for (let i = 0; i < rows.length; i += 6) s += '    ' + rows.slice(i, i + 6).map(([a, b]) => `(${hex(a)}, ${hex(b)})`).join(', ') + ',\n';
  return s + '];\n';
};
const names = (id, list) => {
  const sorted = list.slice().sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
  let s = `pub(super) static ${id}: &[(&str, &[(u32, u32)])] = &[\n`;
  for (const [n, set] of sorted) s += `    ("${n}", ${set}),\n`;
  return s + '];\n';
};
let out =
  `// Generated by oracle/gen_props.js from Node ${process.version} (V8 ${process.versions.v8},\n` +
  `// Unicode ${process.versions.unicode}). Do not edit by hand.\n//\n` +
  `// The code points of each property value \`\\p{...}\` takes in Unicode mode, by\n` +
  `// every name V8 accepts for it, and Unicode mode's case folding classes.\n\n`;
out += names('GENERAL_CATEGORY', gcNames) + '\n';
out += names('BINARY', binaryNames) + '\n';
out += names('SCRIPT', scriptNames) + '\n';
out += names('SCRIPT_EXTENSIONS', scxNames) + '\n';
out += `// Every code point that matches another one case-insensitively in Unicode\n` +
  `// mode, with the smallest code point of its class: sorted by code point\n` +
  `// (FOLD, as (code point, representative)) and by representative\n` +
  `// (FOLD_BY_REP, as (representative, code point)).\n\n`;
out += table('FOLD', '(u32, u32)', fold).replace('static FOLD', 'pub(super) static FOLD') + '\n';
out += table('FOLD_BY_REP', '(u32, u32)', fold.map(([c, r]) => [r, c]).sort((a, b) => a[0] - b[0] || a[1] - b[1])).replace('static FOLD_BY_REP', 'pub(super) static FOLD_BY_REP') + '\n';
for (const [id, ranges] of statics) out += table(id, '(u32, u32)', ranges) + '\n';
fs.writeFileSync(path.join(__dirname, '..', 'src', 'jsre', 'unicode_props.rs'), out.trimEnd() + '\n');
console.log('ok', gcNames.length, binaryNames.length, scriptNames.length, scxNames.length, fold.length, statics.length);
