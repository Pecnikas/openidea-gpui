// Writes what graphql-lsp says about each document of `cases.graphql` to `server.json`:
//   npm install graphql graphql-language-service-cli   (in a folder of its own)
//   node server.mjs <that folder>/node_modules/.bin/graphql-lsp
import { spawn } from 'node:child_process'
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const root = mkdtempSync(join(tmpdir(), 'graphql-cases-'))
for (const name of ['.graphqlrc.yml', 'schema']) cpSync(join(here, name), join(root, name), { recursive: true })
mkdirSync(join(root, 'documents'))
cpSync(join(here, 'shared.graphql'), join(root, 'documents/shared.graphql'))

const cases = readFileSync(join(here, 'cases.graphql'), 'utf8').split(/^### /m).slice(1).map((part) => {
  const end = part.indexOf('\n')
  return { name: part.slice(0, end).replace(/ [+-]$/, ''), text: part.slice(end + 1) }
})

const server = spawn(process.argv[2], ['server', '-m', 'stream', '-c', root], { cwd: root, stdio: ['pipe', 'pipe', 'ignore'] })
const waiting = new Map()
let buffer = Buffer.alloc(0)
server.stdout.on('data', (data) => {
  buffer = Buffer.concat([buffer, data])
  for (;;) {
    const head = buffer.indexOf('\r\n\r\n')
    if (head < 0) return
    const length = Number(/Content-Length: (\d+)/i.exec(buffer.subarray(0, head).toString())[1])
    if (buffer.length < head + 4 + length) return
    const message = JSON.parse(buffer.subarray(head + 4, head + 4 + length).toString())
    buffer = buffer.subarray(head + 4 + length)
    if (message.method === 'textDocument/publishDiagnostics') waiting.get(message.params.uri)?.(message.params.diagnostics)
    else if (message.id !== undefined && message.method) send({ id: message.id, result: [] })
    else waiting.get(message.id)?.(message.result)
  }
})
const send = (message) => {
  const body = JSON.stringify({ jsonrpc: '2.0', ...message })
  server.stdin.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`)
}
const answer = (key) =>
  new Promise((done, fail) => {
    const timer = setTimeout(() => fail(new Error(`no answer for ${key}`)), 20000)
    waiting.set(key, (value) => (clearTimeout(timer), waiting.delete(key), done(value)))
  })

const ready = answer(1)
send({ id: 1, method: 'initialize', params: { processId: process.pid, rootPath: root, rootUri: pathToFileURL(root).href, capabilities: {} } })
await ready
send({ method: 'initialized', params: {} })
const out = {}
for (const [i, { name, text }] of cases.entries()) {
  const path = join(root, `documents/case${i}.graphql`)
  // Each document is alone with the shared one: fragments are looked up in all of them.
  writeFileSync(path, text)
  const uri = pathToFileURL(path).href
  const found = answer(uri)
  send({ method: 'textDocument/didOpen', params: { textDocument: { uri, languageId: 'graphql', version: 1, text } } })
  const list = await found
  out[name] = list.map((d) => ({ line: d.range.start.line, severity: d.severity, message: d.message }))
  const cleared = answer(uri).catch(() => {})
  send({ method: 'textDocument/didChange', params: { textDocument: { uri, version: 2 }, contentChanges: [{ text: '# done\n' }] } })
  await cleared
  rmSync(path)
}
writeFileSync(join(here, 'server.json'), JSON.stringify(out, null, 2) + '\n')
console.log(`${cases.length} documents, ${Object.values(out).flat().length} problems`)
server.kill()
rmSync(root, { recursive: true, force: true })
