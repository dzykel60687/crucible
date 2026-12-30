// What five keyboards send: for each key, by its place (`code`), the character it gives. Only what
// the shortcuts need. No layout is loaded into Windows for it: that would change the session of
// whoever uses the computer.
const LETTERS = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ'
const latin = Object.fromEntries([...LETTERS].map((c) => [`Key${c}`, c.toLowerCase()]))
const digits = Object.fromEntries([...'1234567890'].map((c) => [`Digit${c}`, c]))
const row = (keys: string, start: string) => Object.fromEntries([...start].map((c, i) => [`Key${c}`, [...keys][i]]))

export const KEYBOARDS: Record<string, Record<string, string>> = {
  'US English': { ...latin, ...digits, Backquote: '`', Comma: ',', Minus: '-', Equal: '=' },
  German: { ...latin, KeyY: 'z', KeyZ: 'y', ...digits, Backquote: 'Dead', Comma: ',', Slash: '-', BracketRight: '+' },
  French: { ...latin, KeyA: 'q', KeyQ: 'a', KeyW: 'z', KeyZ: 'w', KeyM: ',', Semicolon: 'm', ...Object.fromEntries([...'&é"\'(-è_çà'].map((c, i) => [`Digit${(i + 1) % 10}`, c])), Backquote: '²' },
  Czech: { ...latin, KeyY: 'z', KeyZ: 'y', ...Object.fromEntries([...'+ěščřžýáíé'].map((c, i) => [`Digit${(i + 1) % 10}`, c])), Backquote: ';', Comma: ',' },
  Russian: { ...row('йцукенгшщз', 'QWERTYUIOP'), ...row('фывапролд', 'ASDFGHJKL'), ...row('ячсмить', 'ZXCVBNM'), ...digits, Backquote: 'ё' },
}

/** The key a hand on that keyboard presses for a shortcut's letter: the one that gives it, or, on
 *  another alphabet, the one where it is printed beside the other. */
export function keyFor(layout: string, wanted: string): { key: string; code: string; vk: number } {
  const map = KEYBOARDS[layout], own = Object.entries(map).find(([, k]) => k === wanted)
  const code = own?.[0] ?? (wanted === '`' ? 'Backquote' : /\d/.test(wanted) ? `Digit${wanted}` : wanted === ',' ? 'Comma' : `Key${wanted.toUpperCase()}`)
  // Windows' own number for a key follows the letter where the layout has Latin ones.
  return { key: map[code] ?? wanted, code, vk: /^[a-z0-9]$/.test(wanted) ? wanted.toUpperCase().charCodeAt(0) : wanted === ',' ? 188 : wanted === '`' ? 192 : 0 }
}
