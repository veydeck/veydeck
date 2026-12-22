/**
 * 检查中英文词典的键是否一致，报告缺失和未使用的翻译。脚本不会改写词典。
 *
 * 在仓库根目录运行 `pnpm -C frontend lint:i18n`，或通过 `pnpm -C frontend lint` 一并检查。
 * 修改检查逻辑后，运行 `node --test scripts/check-i18n-usage.test.mjs`。
 *
 * 检查范围包括 Vue 模板、TypeScript 生产代码、主控消息键、应用注册和日志事件。
 * 测试夹具和注释中的引用不计入使用次数。
 *
 * 动态键按路径段匹配。例如 `app.nodes.precheck.status.${status}Short` 只匹配
 * 同一层以 Short 结尾的键。若拼接范围覆盖多个功能，在 dynamicRanges 中限定取值。
 * 清理未使用的翻译前，先核对运行时来源，再同步修改中英文词典。
 */
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import ts from '../frontend/node_modules/typescript/lib/typescript.js'
import { parse } from '../frontend/node_modules/vue/compiler-sfc/index.mjs'

/** 返回叶子键及其声明位置，避免执行词典模块。 */
export function localeKeys(file, text, links = new Map()) {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true)
  const keys = new Map()
  /** 遍历词典层级并记录链接关系。 */
  function visit(object, prefix = '') {
    for (const property of object.properties) {
      if (!ts.isPropertyAssignment(property)) continue
      const name = property.name.text
      const key = prefix ? prefix + '.' + name : name
      if (ts.isObjectLiteralExpression(property.initializer)) visit(property.initializer, key)
      else {
        const where = location(source, property, 1)
        keys.set(key, where)
        // Vue I18n 链接消息仅在来源键仍被使用时才会引用目标键。
        if (ts.isStringLiteralLike(property.initializer)) {
          for (const [, target] of property.initializer.text.matchAll(/@(?:\.\w+)?:([\w.-]+)/g)) {
            if (!links.has(key)) links.set(key, [])
            links.get(key).push({ target, where })
          }
        }
      }
    }
  }
  for (const statement of source.statements) {
    if (ts.isExportAssignment(statement) && ts.isObjectLiteralExpression(statement.expression)) {
      visit(statement.expression)
    }
    if (ts.isVariableStatement(statement)) {
      for (const { initializer } of statement.declarationList.declarations) {
        if (initializer && ts.isObjectLiteralExpression(initializer)) visit(initializer)
      }
    }
  }
  return keys
}

/** Vue 表达式行号相对于原始文件中的脚本块或模板位置。 */
function location(source, node, start) {
  return (
    source.fileName +
    ':' +
    (start + source.getLineAndCharacterOfPosition(node.getStart(source)).line)
  )
}

/** 每个未知插值只匹配一个键段，不跨越点号。保留固定前后缀。 */
function keyParts(node) {
  if (ts.isStringLiteralLike(node)) return [node.text]
  if (ts.isParenthesizedExpression(node) || ts.isAsExpression(node))
    return keyParts(node.expression)
  if (ts.isConditionalExpression(node))
    return [...keyParts(node.whenTrue), ...keyParts(node.whenFalse)]
  if (ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.PlusToken) {
    const suffixes = keyParts(node.right)
    return keyParts(node.left).flatMap((left) => suffixes.map((right) => left + right))
  }
  if (ts.isTemplateExpression(node)) {
    let paths = [node.head.text]
    for (const span of node.templateSpans) {
      const values = keyParts(span.expression)
      paths = paths.flatMap((prefix) => values.map((value) => prefix + value + span.literal.text))
    }
    return paths
  }
  return ['*']
}

/** 解析脚本及 Vue 插值、指令表达式，跳过注释、类型声明和纯展示文本。 */
export function scanFrontend(file, text, record) {
  /** 脚本块和模板表达式使用同一套 TypeScript 语法解析。 */
  function script(code, start) {
    const source = ts.createSourceFile(file, code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS)
    /** 直接调用可以校验不存在的命名空间，间接配置匹配已声明的翻译域。 */
    function visit(node) {
      if (ts.isTypeNode(node)) return
      const direct =
        ts.isCallExpression(node) &&
        /^(?:\$?t|te)$/.test(node.expression.name?.text ?? node.expression.text)
      if (direct && node.arguments.length) {
        for (const key of keyParts(node.arguments[0]))
          record(key, location(source, node, start), true)
      }
      // 选项表、窗口标题和先赋值再传给 t() 的键也属于生产引用。
      const concat =
        ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.PlusToken
      const inConcat =
        node.parent &&
        ts.isBinaryExpression(node.parent) &&
        node.parent.operatorToken.kind === ts.SyntaxKind.PlusToken
      if (!inConcat && (ts.isStringLiteralLike(node) || ts.isTemplateExpression(node) || concat)) {
        for (const key of keyParts(node)) {
          if (key.includes('.')) record(key, location(source, node, start), false)
        }
      }
      ts.forEachChild(node, visit)
    }
    visit(source)
  }
  if (!file.endsWith('.vue')) return script(text, 1)
  const { descriptor, errors } = parse(text, { filename: file })
  if (errors.length) throw new Error(file + ': ' + errors.join('\n'))
  for (const block of [descriptor.script, descriptor.scriptSetup]) {
    if (block) script(block.content, block.loc.start.line)
  }
  /** 从 Vue 模板中提取指令、插值及翻译组件。 */
  function template(node) {
    for (const prop of node.props ?? []) {
      if (node.tag === 'i18n-t' && prop.name === 'keypath' && prop.value)
        record(prop.value.content, file + ':' + prop.loc.start.line, true)
      if (prop.name === 't' && prop.exp)
        script('t(' + prop.exp.content + ')', prop.exp.loc.start.line)
      if (prop.arg && !prop.arg.isStatic) script(prop.arg.content, prop.arg.loc.start.line)
    }
    for (const exp of [node.content, ...(node.props ?? []).map((prop) => prop.exp)]) {
      if (exp?.loc && exp.content) script(exp.content, exp.loc.start.line)
    }
    for (const child of node.children ?? []) template(child)
  }
  if (descriptor.template) template(descriptor.template.ast)
}

/** 仅遍历生产源码目录，测试夹具和词典本身不构成使用依据。 */
function* files(dir, extension) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const file = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      if (!['locales', '__tests__', 'tests', '__mocks__', '__fixtures__'].includes(entry.name))
        yield* files(file, extension)
    } else if (
      extension.test(file) &&
      !/(?:\.(?:spec|test|d)\.ts|(?:^|[/_])tests?\.rs)$/.test(file)
    )
      yield file
  }
}

/** 应用名称、后端消息和操作日志事件由主控提供，不能只扫描前端。 */
export function scanBackend(file, text, record) {
  /** 将后端注册位置映射到与前端一致的诊断格式。 */
  function report(match, key) {
    record(key, file + ':' + text.slice(0, match.index).split('\n').length, true)
  }
  // 保留换行用于定位，避免把注释中的历史键计入引用。
  text = text.replace(/\/\*[\s\S]*?\*\//g, (block) => block.replace(/[^\n]/g, ' '))
  if (file.endsWith('.sql')) {
    text = text.replace(/--.*/g, '')
    for (const m of text.matchAll(/'(app\.[\w.]+\.appName)'/g)) report(m, m[1])
    return
  }
  text = text.replace(/"(?:\\.|[^"\\\n])*"|\/\/[^\n]*/g, (token) =>
    token.startsWith('//') ? '' : token,
  )
  for (const m of text.matchAll(
    /(?:with_message_key\(\s*|label_key:\s*)"([\w-]+(?:\.[\w-]+)+)"|"((?:api|app)\.[\w.]+)"/g,
  ))
    report(m, m[1] ?? m[2])
  if (file === 'crates/veydeck/src/services/logging.rs') {
    const start = text.indexOf('const REGISTERED_EVENT_GROUPS')
    const end = text.indexOf('fn registered_event', start)
    if (start < 0 || end < 0) throw new Error('无法定位操作日志事件注册表')
    const events = [...text.slice(start, end).matchAll(/"([a-z][a-z0-9_]+)"/g)]
    if (!events.length) throw new Error('操作日志事件注册表为空，请核对注册格式')
    for (const m of events) {
      report({ index: start + m.index }, 'app.operationLog.events.' + m[1])
    }
  }
}

/** 约束跨多个功能的动态拼接。仅当源码中确实存在相应模式时才应用这些取值。 */
const dynamicRanges = new Map([
  [
    'app.suiteCenter.*',
    ['overview', 'diagnostics', 'data', 'queue', 'uploading', 'done', 'skipped', 'failed'],
  ],
  ['app.suiteCenter.messages.*Failed', ['enable', 'disable', 'uninstall']],
  ['app.suiteCenter.messages.*Success', ['enable', 'disable', 'uninstall']],
  ['app.fileManager.*', ['file', 'dir', 'symlink', 'other']],
  [
    'fileBrowser.*',
    [
      'icons',
      'details',
      'ascending',
      'descending',
      'differentNode',
      'emptySelection',
      'tooMany',
      'invalidTarget',
      'permissionDenied',
      'movePending',
      'emptyDrop',
    ],
  ],
  ['taskCenter.*', ['files', 'other']],
  ['app.operationLog.*.*', ['outcomes', 'impacts', 'modules']],
  [
    'app.diskManager.*.*',
    [
      'identity',
      'inventoryStatus',
      'media',
      'operationKind',
      'operationStatus',
      'ownership',
      'protection',
      'topology',
      'warnings',
    ],
  ],
  ['app.nodes.detail.*.*', ['runtime', 'method']],
])

/** 汇总直接引用和动态模式，按文件及行号输出可定位的错误。 */
export function audit(zh, en, scan, links = new Map()) {
  const issues = []
  const keys = new Set([...zh.keys(), ...en.keys()])
  const roots = new Set([...keys].map((key) => key.split('.')[0]))
  const used = new Set()
  const patterns = new Map()
  const missing = new Map()
  /** 区分直接调用和选项表等间接引用，排除路径、URL 等普通字符串。 */
  function record(key, where, direct) {
    if (!direct && (!roots.has(key.split('.')[0]) || !/^[\w-]+(?:\.[\w*-]+)+$/.test(key))) return
    if (key.includes('*')) {
      if (!/^[\w-]+\.[\w.*-]+$/.test(key)) return
      const choices = dynamicRanges.get(key)
      // 日志事件以 Rust 注册表为准，动态回退不能让已注销的事件永久存活。
      if (key === 'app.operationLog.events.*') return
      if (choices) {
        for (const value of choices) record(key.replace('*', value), where, true)
      } else patterns.set(key, where)
    } else if (keys.has(key)) used.add(key)
    else if (key && !missing.has(key)) missing.set(key, where)
  }
  scan(record)
  for (const [pattern, where] of patterns) {
    const re = new RegExp(
      '^' + pattern.replace(/\*+/g, '*').replaceAll('.', '\\.').replaceAll('*', '[^.]+') + '$',
    )
    let matched = false
    for (const key of keys)
      if (re.test(key)) {
        used.add(key)
        matched = true
      }
    if (!matched) missing.set(pattern, where)
  }
  for (const key of used)
    for (const { target, where } of links.get(key) ?? []) record(target, where, true)
  for (const [key, where] of missing) issues.push(where + ' 缺少翻译 ' + key)
  for (const key of keys) {
    if (!zh.has(key) || !en.has(key))
      issues.push(
        (zh.get(key) ?? en.get(key)) + ' 缺少' + (zh.has(key) ? '英文' : '中文') + '翻译 ' + key,
      )
    else if (!used.has(key)) issues.push(zh.get(key) + ' 未使用 ' + key)
  }
  return issues
}

/** 与 pnpm lint 和提交前检查共享入口，不依赖命令的工作目录。 */
function main() {
  const root = path.resolve(import.meta.dirname, '..')
  const read = (file) => fs.readFileSync(path.resolve(root, file), 'utf8')
  const links = new Map()
  const dict = (file) => localeKeys(file, read(file), links)
  const issues = audit(
    dict('frontend/src/locales/zh.ts'),
    dict('frontend/src/locales/en.ts'),
    (record) => {
      for (const file of files(path.join(root, 'frontend/src'), /\.(vue|ts)$/)) {
        scanFrontend(path.relative(root, file).split(path.sep).join('/'), read(file), record)
      }
      for (const crate of fs.readdirSync(path.join(root, 'crates'))) {
        const dir = path.join(root, 'crates', crate, 'src')
        if (!fs.existsSync(dir)) continue
        for (const file of files(dir, /\.rs$/))
          scanBackend(path.relative(root, file).split(path.sep).join('/'), read(file), record)
      }
      for (const file of files(path.join(root, 'crates/veydeck/migrations'), /\.sql$/)) {
        scanBackend(path.relative(root, file).split(path.sep).join('/'), read(file), record)
      }
    },
    links,
  )
  if (issues.length) {
    console.error(issues.join('\n'))
    process.exitCode = 1
  }
}
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main()
