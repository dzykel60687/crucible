// The names of the engine's commands, as its `help` lists them. The console completes them; and what
// needs a command that this engine does not have is not offered.
let names: string[] = []
export const setNames = (n: string[]) => { names = n }
export const has = (name: string) => names.includes(name)
export const beginningWith = (text: string) => names.filter((n) => n.startsWith(text))
