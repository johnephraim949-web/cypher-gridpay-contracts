import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, existsSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve, join } from 'node:path';

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);
const relayerRoot = resolve(__dirname, '..');
const repoRoot = resolve(relayerRoot, '..', '..');

const openapiPath = join(relayerRoot, 'openapi.yaml');
const fixturesDir = __dirname;
const schemasDir = join(repoRoot, 'docs', 'schemas');

// ---------------------------------------------------------------------------
// Minimal YAML parser (subset sufficient for OpenAPI documents)
// Supports: mappings, sequences, scalars, quoted strings, flow sequences,
// block scalars (| and >), comments, anchors are NOT supported.
// ---------------------------------------------------------------------------

function stripComment(line) {
  let inSingle = false;
  let inDouble = false;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (ch === "'" && !inDouble) inSingle = !inSingle;
    else if (ch === '"' && !inSingle) {
      if (line[i - 1] !== '\\') inDouble = !inDouble;
    } else if (ch === '#' && !inSingle && !inDouble) {
      if (i === 0 || /\s/.test(line[i - 1])) {
        return line.slice(0, i);
      }
    }
  }
  return line;
}

function parseScalar(raw) {
  const value = raw.trim();
  if (value === '') return null;
  if (value === 'null' || value === '~') return null;
  if (value === 'true') return true;
  if (value === 'false') return false;
  if (/^-?\d+$/.test(value)) return Number(value);
  if (/^-?\d+\.\d+$/.test(value)) return Number(value);
  if (value.startsWith('"') && value.endsWith('"') && value.length >= 2) {
    return value
      .slice(1, -1)
      .replace(/\\"/g, '"')
      .replace(/\\n/g, '\n')
      .replace(/\\t/g, '\t')
      .replace(/\\\\/g, '\\');
  }
  if (value.startsWith("'") && value.endsWith("'") && value.length >= 2) {
    return value.slice(1, -1).replace(/''/g, "'");
  }
  if (value.startsWith('[') && value.endsWith(']')) {
    const inner = value.slice(1, -1).trim();
    if (inner === '') return [];
    return splitFlow(inner).map((part) => parseScalar(part));
  }
  if (value.startsWith('{') && value.endsWith('}')) {
    const inner = value.slice(1, -1).trim();
    const obj = {};
    if (inner === '') return obj;
    for (const part of splitFlow(inner)) {
      const idx = part.indexOf(':');
      if (idx === -1) continue;
      const key = parseScalar(part.slice(0, idx));
      obj[String(key)] = parseScalar(part.slice(idx + 1));
    }
    return obj;
  }
  return value;
}

function splitFlow(str) {
  const parts = [];
  let depth = 0;
  let current = '';
  let inSingle = false;
  let inDouble = false;
  for (let i = 0; i < str.length; i++) {
    const ch = str[i];
    if (ch === "'" && !inDouble) inSingle = !inSingle;
    else if (ch === '"' && !inSingle && str[i - 1] !== '\\') inDouble = !inDouble;
    if (!inSingle && !inDouble) {
      if (ch === '[' || ch === '{') depth++;
      else if (ch === ']' || ch === '}') depth--;
      else if (ch === ',' && depth === 0) {
        parts.push(current);
        current = '';
        continue;
      }
    }
    current += ch;
  }
  if (current.trim() !== '') parts.push(current);
  return parts;
}

function parseYaml(text) {
  const rawLines = text.replace(/\r\n/g, '\n').split('\n');
  const lines = [];
  for (let i = 0; i < rawLines.length; i++) {
    const original = rawLines[i];
    const noComment = stripComment(original);
    if (noComment.trim() === '') continue;
    if (noComment.trim() === '---' || noComment.trim() === '...') continue;
    const indent = noComment.match(/^ */)[0].length;
    lines.push({ indent, content: noComment.slice(indent), raw: original });
  }

  let pos = 0;

  function parseBlock(minIndent) {
    if (pos >= lines.length) return null;
    const first = lines[pos];
    if (first.indent < minIndent) return null;
    if (first.content.startsWith('- ') || first.content === '-') {
      return parseSequence(first.indent);
    }
    return parseMapping(first.indent);
  }

  function parseSequence(indent) {
    const arr = [];
    while (pos < lines.length) {
      const line = lines[pos];
      if (line.indent < indent) break;
      if (line.indent > indent) break;
      if (!(line.content.startsWith('- ') || line.content === '-')) break;
      const rest = line.content === '-' ? '' : line.content.slice(2);
      pos++;
      if (rest.trim() === '') {
        const child = parseBlock(indent + 1);
        arr.push(child);
      } else if (looksLikeMappingEntry(rest)) {
        // inline mapping start within sequence item
        const obj = {};
        const entry = parseMappingEntry(rest, indent + 2);
        Object.assign(obj, entry.value);
        // continue reading sibling keys at deeper indent
        while (pos < lines.length && lines[pos].indent > indent) {
          const next = lines[pos];
          if (next.indent < indent + 2) break;
          if (next.content.startsWith('- ') || next.content === '-') break;
          const sub = parseMapping(next.indent);
          if (sub && typeof sub === 'object') Object.assign(obj, sub);
          break;
        }
        arr.push(obj);
      } else {
        arr.push(parseScalar(rest));
      }
    }
    return arr;
  }

  function looksLikeMappingEntry(str) {
    // key: value or key:
    let inSingle = false;
    let inDouble = false;
    for (let i = 0; i < str.length; i++) {
      const ch = str[i];
      if (ch === "'" && !inDouble) inSingle = !inSingle;
      else if (ch === '"' && !inSingle && str[i - 1] !== '\\') inDouble = !inDouble;
      else if (ch === ':' && !inSingle && !inDouble) {
        if (i === str.length - 1 || /\s/.test(str[i + 1])) return true;
      }
    }
    return false;
  }

  function splitKeyValue(str) {
    let inSingle = false;
    let inDouble = false;
    for (let i = 0; i < str.length; i++) {
      const ch = str[i];
      if (ch === "'" && !inDouble) inSingle = !inSingle;
      else if (ch === '"' && !inSingle && str[i - 1] !== '\\') inDouble = !inDouble;
      else if (ch === ':' && !inSingle && !inDouble) {
        if (i === str.length - 1 || /\s/.test(str[i + 1])) {
          return [str.slice(0, i).trim(), str.slice(i + 1).trim()];
        }
      }
    }
    return [str.trim(), ''];
  }

  function parseMappingEntry(content, indent) {
    const [rawKey, rawValue] = splitKeyValue(content);
    const key = String(parseScalar(rawKey));
    const obj = {};
    if (rawValue === '') {
      const child = parseBlock(indent + 1);
      obj[key] = child;
    } else if (rawValue === '|' || rawValue === '>' || rawValue === '|-' || rawValue === '>-') {
      // block scalar
      const blockLines = [];
      while (pos < lines.length && lines[pos].indent > indent) {
        blockLines.push(lines[pos].content);
        pos++;
      }
      obj[key] = blockLines.join(rawValue.startsWith('|') ? '\n' : ' ');
    } else {
      obj[key] = parseScalar(rawValue);
    }
    return { key, value: obj };
  }

  function parseMapping(indent) {
    const obj = {};
    while (pos < lines.length) {
      const line = lines[pos];
      if (line.indent < indent) break;
      if (line.indent > indent) break;
      if (line.content.startsWith('- ') || line.content === '-') break;
      const [rawKey, rawValue] = splitKeyValue(line.content);
      const key = String(parseScalar(rawKey));
      pos++;
      if (rawValue === '') {
        const child = parseBlock(indent + 1);
        obj[key] = child;
      } else if (rawValue === '|' || rawValue === '>' || rawValue === '|-' || rawValue === '>-') {
        const blockLines = [];
        while (pos < lines.length && lines[pos].indent > indent) {
          blockLines.push(lines[pos].content);
          pos++;
        }
        obj[key] = blockLines.join(rawValue.startsWith('|') ? '\n' : ' ');
      } else {
        obj[key] = parseScalar(rawValue);
      }
    }
    return obj;
  }

  return parseBlock(0);
}

// ---------------------------------------------------------------------------
// JSON Schema (draft 2020-12 subset) validator
// ---------------------------------------------------------------------------

function resolveRef(rootSchema, ref) {
  if (!ref.startsWith('#/')) {
    throw new Error(`Unsupported $ref: ${ref}`);
  }
  const parts = ref.slice(2).split('/').map((p) => p.replace(/~1/g, '/').replace(/~0/g, '~'));
  let node = rootSchema;
  for (const part of parts) {
    if (node == null || typeof node !== 'object' || !(part in node)) {
      throw new Error(`Unresolvable $ref: ${ref}`);
    }
    node = node[part];
  }
  return node;
}

function typeOf(value) {
  if (value === null) return 'null';
  if (Array.isArray(value)) return 'array';
  if (typeof value === 'number') return Number.isInteger(value) ? 'integer' : 'number';
  return typeof value;
}

function matchesType(value, type) {
  const actual = typeOf(value);
  if (type === 'number') return actual === 'number' || actual === 'integer';
  return actual === type;
}

function validateSchema(schema, value, rootSchema, path, errors) {
  if (schema === true || schema === undefined || schema === null) return;
  if (schema === false) {
    errors.push(`${path}: schema is false (no value allowed)`);
    return;
  }
  if (typeof schema !== 'object') return;

  if (schema.$ref) {
    const target = resolveRef(rootSchema, schema.$ref);
    validateSchema(target, value, rootSchema, path, errors);
    return;
  }

  if (schema.type !== undefined) {
    const types = Array.isArray(schema.type) ? schema.type : [schema.type];
    if (!types.some((t) => matchesType(value, t))) {
      errors.push(`${path}: expected type ${types.join('|')}, got ${typeOf(value)}`);
      return;
    }
  }

  if (schema.enum !== undefined) {
    const ok = schema.enum.some((e) => JSON.stringify(e) === JSON.stringify(value));
    if (!ok) errors.push(`${path}: value ${JSON.stringify(value)} not in enum`);
  }

  if (schema.const !== undefined) {
    if (JSON.stringify(schema.const) !== JSON.stringify(value)) {
      errors.push(`${path}: expected const ${JSON.stringify(schema.const)}`);
    }
  }

  if (typeof value === 'string') {
    if (schema.minLength !== undefined && value.length < schema.minLength) {
      errors.push(`${path}: string shorter than minLength ${schema.minLength}`);
    }
    if (schema.maxLength !== undefined && value.length > schema.maxLength) {
      errors.push(`${path}: string longer than maxLength ${schema.maxLength}`);
    }
    if (schema.pattern !== undefined) {
      const re = new RegExp(schema.pattern);
      if (!re.test(value)) {
        errors.push(`${path}: string does not match pattern ${schema.pattern}`);
      }
    }
    if (schema.format !== undefined) {
      validateFormat(schema.format, value, path, errors);
    }
  }

  if (typeof value === 'number') {
    if (schema.minimum !== undefined && value < schema.minimum) {
      errors.push(`${path}: number below minimum ${schema.minimum}`);
    }
    if (schema.maximum !== undefined && value > schema.maximum) {
      errors.push(`${path}: number above maximum ${schema.maximum}`);
    }
    if (schema.exclusiveMinimum !== undefined && value <= schema.exclusiveMinimum) {
      errors.push(`${path}: number not above exclusiveMinimum ${schema.exclusiveMinimum}`);
    }
    if (schema.exclusiveMaximum !== undefined && value >= schema.exclusiveMaximum) {
      errors.push(`${path}: number not below exclusiveMaximum ${schema.exclusiveMaximum}`);
    }
  }

  if (Array.isArray(value)) {
    if (schema.minItems !== undefined && value.length < schema.minItems) {
      errors.push(`${path}: array shorter than minItems ${schema.minItems}`);
    }
    if (schema.maxItems !== undefined && value.length > schema.maxItems) {
      errors.push(`${path}: array longer than maxItems ${schema.maxItems}`);
    }
    if (schema.items !== undefined) {
      value.forEach((item, idx) => {
        validateSchema(schema.items, item, rootSchema, `${path}[${idx}]`, errors);
      });
    }
  }

  if (value !== null && typeof value === 'object' && !Array.isArray(value)) {
    const keys = Object.keys(value);
    if (schema.required !== undefined) {
      for (const req of schema.required) {
        if (!(req in value)) {
          errors.push(`${path}: missing required property "${req}"`);
        }
      }
    }
    if (schema.minProperties !== undefined && keys.length < schema.minProperties) {
      errors.push(`${path}: fewer than minProperties ${schema.minProperties}`);
    }
    if (schema.maxProperties !== undefined && keys.length > schema.maxProperties) {
      errors.push(`${path}: more than maxProperties ${schema.maxProperties}`);
    }
    const props = schema.properties || {};
    for (const key of keys) {
      if (key in props) {
        validateSchema(props[key], value[key], rootSchema, `${path}.${key}`, errors);
      } else if (schema.additionalProperties === false) {
        errors.push(`${path}: additional property "${key}" is not allowed`);
      } else if (schema.additionalProperties && typeof schema.additionalProperties === 'object') {
        validateSchema(schema.additionalProperties, value[key], rootSchema, `${path}.${key}`, errors);
      }
    }
  }

  if (schema.allOf) {
    for (const sub of schema.allOf) {
      validateSchema(sub, value, rootSchema, path, errors);
    }
  }
  if (schema.anyOf) {
    const anyErrors = [];
    let matched = false;
    for (const sub of schema.anyOf) {
      const local = [];
      validateSchema(sub, value, rootSchema, path, local);
      if (local.length === 0) {
        matched = true;
        break;
      }
      anyErrors.push(...local);
    }
    if (!matched) errors.push(`${path}: value does not match anyOf`);
  }
  if (schema.oneOf) {
    let matches = 0;
    for (const sub of schema.oneOf) {
      const local = [];
      validateSchema(sub, value, rootSchema, path, local);
      if (local.length === 0) matches++;
    }
    if (matches !== 1) errors.push(`${path}: value matched ${matches} oneOf branches (expected 1)`);
  }
  if (schema.not) {
    const local = [];
    validateSchema(schema.not, value, rootSchema, path, local);
    if (local.length === 0) errors.push(`${path}: value must not match "not" schema`);
  }
}

function validateFormat(format, value, path, errors) {
  switch (format) {
    case 'date-time': {
      if (Number.isNaN(Date.parse(value))) {
        errors.push(`${path}: invalid date-time "${value}"`);
      }
      break;
    }
    case 'uri': {
      try {
        new URL(value);
      } catch {
        errors.push(`${path}: invalid uri "${value}"`);
      }
      break;
    }
    case 'email': {
      if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(value)) {
        errors.push(`${path}: invalid email "${value}"`);
      }
      break;
    }
    case 'uuid': {
      if (!/^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/.test(value)) {
        errors.push(`${path}: invalid uuid "${value}"`);
      }
      break;
    }
    case 'date': {
      if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) {
        errors.push(`${path}: invalid date "${value}"`);
      }
      break;
    }
    default:
      // Unknown formats are treated as annotations per JSON Schema spec.
      break;
  }
}

function validateAgainstSchema(schema, value) {
  const errors = [];
  validateSchema(schema, value, schema, '$', errors);
  return errors;
}

// ---------------------------------------------------------------------------
// OpenAPI 3.1 structural validation
// ---------------------------------------------------------------------------

function validateOpenApiDocument(doc) {
  const errors = [];
  if (!doc || typeof doc !== 'object') {
    errors.push('OpenAPI document is not an object');
    return errors;
  }
  if (typeof doc.openapi !== 'string' || !/^3\.1\.\d+$/.test(doc.openapi)) {
    errors.push(`openapi version must be 3.1.x, got ${JSON.stringify(doc.openapi)}`);
  }
  if (!doc.info || typeof doc.info !== 'object') {
    errors.push('info object is required');
  } else {
    if (typeof doc.info.title !== 'string' || doc.info.title.length === 0) {
      errors.push('info.title is required');
    }
    if (typeof doc.info.version !== 'string' || doc.info.version.length === 0) {
      errors.push('info.version is required');
    }
  }
  if (!doc.paths || typeof doc.paths !== 'object') {
    errors.push('paths object is required');
  } else {
    for (const [route, pathItem] of Object.entries(doc.paths)) {
      if (!route.startsWith('/')) {
        errors.push(`path "${route}" must start with "/"`);
      }
      if (!pathItem || typeof pathItem !== 'object') {
        errors.push(`path item for "${route}" must be an object`);
        continue;
      }
      for (const [method, operation] of Object.entries(pathItem)) {
        if (!['get', 'put', 'post', 'delete', 'options', 'head', 'patch', 'trace'].includes(method)) {
          continue;
        }
        if (!operation || typeof operation !== 'object') {
          errors.push(`${method.toUpperCase()} ${route}: operation must be an object`);
          continue;
        }
        if (!operation.responses || typeof operation.responses !== 'object') {
          errors.push(`${method.toUpperCase()} ${route}: responses object is required`);
        }
      }
    }
  }
  if (doc.components && typeof doc.components === 'object') {
    for (const section of ['schemas', 'responses', 'parameters', 'requestBodies', 'securitySchemes']) {
      if (doc.components[section] !== undefined && typeof doc.components[section] !== 'object') {
        errors.push(`components.${section} must be an object`);
      }
    }
  }
  return errors;
}

function resolveOpenApiRef(doc, ref) {
  if (!ref.startsWith('#/')) throw new Error(`Unsupported $ref: ${ref}`);
  const parts = ref.slice(2).split('/').map((p) => p.replace(/~1/g, '/').replace(/~0/g, '~'));
  let node = doc;
  for (const part of parts) {
    if (node == null || typeof node !== 'object' || !(part in node)) {
      throw new Error(`Unresolvable $ref: ${ref}`);
    }
    node = node[part];
  }
  return node;
}

function deref(doc, node) {
  let current = node;
  let guard = 0;
  while (current && typeof current === 'object' && typeof current.$ref === 'string') {
    current = resolveOpenApiRef(doc, current.$ref);
    if (++guard > 50) throw new Error('Circular $ref detected');
  }
  return current;
}

function getOperation(doc, method, route) {
  const pathItem = doc.paths && doc.paths[route];
  if (!pathItem) return null;
  return pathItem[method.toLowerCase()] || null;
}

function getResponseSchema(doc, method, route, status) {
  const op = getOperation(doc, method, route);
  if (!op || !op.responses) return null;
  const response = op.responses[String(status)] || op.responses.default;
  if (!response) return null;
  const resolved = deref(doc, response);
  const content = resolved && resolved.content;
  if (!content) return null;
  const media = content['application/json'] || Object.values(content)[0];
  if (!media || !media.schema) return null;
  return media.schema;
}

function getRequestBodySchema(doc, method, route) {
  const op = getOperation(doc, method, route);
  if (!op || !op.requestBody) return null;
  const body = deref(doc, op.requestBody);
  const content = body && body.content;
  if (!content) return null;
  const media = content['application/json'] || Object.values(content)[0];
  if (!media || !media.schema) return null;
  return media.schema;
}

// ---------------------------------------------------------------------------
// Fixture loading
// ---------------------------------------------------------------------------

function loadFixtures() {
  if (!existsSync(fixturesDir)) return [];
  const files = readdirSync(fixturesDir).filter((f) => f.endsWith('.fixture.json'));
  return files.map((file) => {
    const full = join(fixturesDir, file);
    const data = JSON.parse(readFileSync(full, 'utf8'));
    return { file, data };
  });
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

const openapiText = readFileSync(openapiPath, 'utf8');
const openapiDoc = parseYaml(openapiText);

test('services/relayer/openapi.yaml parses as valid OpenAPI 3.1', () => {
  const errors = validateOpenApiDocument(openapiDoc);
  assert.deepEqual(errors, [], `OpenAPI structural errors:\n${errors.join('\n')}`);
});

test('openapi.yaml documents required relayer endpoints', () => {
  const required = [
    ['post', '/v1/relayer/sponsor'],
    ['get', '/healthz'],
    ['get', '/readyz'],
    ['get', '/metrics'],
  ];
  for (const [method, route] of required) {
    const op = getOperation(openapiDoc, method, route);
    assert.ok(op, `Missing operation ${method.toUpperCase()} ${route}`);
    assert.ok(op.responses && Object.keys(op.responses).length > 0, `${method.toUpperCase()} ${route} has no responses`);
  }
});

test('openapi.yaml defines security schemes and error envelope', () => {
  const schemes = openapiDoc.components && openapiDoc.components.securitySchemes;
  assert.ok(schemes && Object.keys(schemes).length > 0, 'components.securitySchemes must be defined');
  const schemas = openapiDoc.components && openapiDoc.components.schemas;
  assert.ok(schemas, 'components.schemas must be defined');
  const hasErrorSchema = Object.keys(schemas).some((name) => /error/i.test(name));
  assert.ok(hasErrorSchema, 'An error envelope schema must be defined in components.schemas');
});

test('sponsor request body schema forbids additional properties', () => {
  const schema = getRequestBodySchema(openapiDoc, 'post', '/v1/relayer/sponsor');
  assert.ok(schema, 'POST /v1/relayer/sponsor must define a request body schema');
  const resolved = deref(openapiDoc, schema);
  assert.equal(resolved.additionalProperties, false, 'sponsor request body must set additionalProperties: false');
});

test('docs/schemas JSON Schemas are valid JSON Schema documents', () => {
  const expected = ['webhook-event.schema.json', 'smart-meter-reading.schema.json'];
  for (const name of expected) {
    const full = join(schemasDir, name);
    assert.ok(existsSync(full), `Missing schema file ${full}`);
    const schema = JSON.parse(readFileSync(full, 'utf8'));
    assert.equal(typeof schema, 'object');
    assert.ok(schema.$schema, `${name} must declare $schema`);
    assert.ok(schema.type, `${name} must declare type`);
  }
});

const fixtures = loadFixtures();

test('sample fixtures exist for contract validation', () => {
  assert.ok(fixtures.length > 0, 'Expected at least one *.fixture.json file in services/relayer/test/');
});

for (const { file, data } of fixtures) {
  const label = `${file}`;

  if (data.request) {
    test(`${label}: request conforms to OpenAPI request body schema`, () => {
      const { method, path, body } = data.request;
      const schema = getRequestBodySchema(openapiDoc, method, path);
      assert.ok(schema, `No request body schema for ${method.toUpperCase()} ${path}`);
      const errors = validateAgainstSchema(schema, body);
      assert.deepEqual(errors, [], `Request schema errors:\n${errors.join('\n')}`);
    });
  }

  if (data.response) {
    test(`${label}: response conforms to OpenAPI response schema`, () => {
      const { method, path, status, body } = data.response;
      const schema = getResponseSchema(openapiDoc, method, path, status);
      assert.ok(schema, `No response schema for ${method.toUpperCase()} ${path} ${status}`);
      const errors = validateAgainstSchema(schema, body);
      assert.deepEqual(errors, [], `Response schema errors:\n${errors.join('\n')}`);
    });
  }

  if (data.jsonSchema) {
    test(`${label}: payload conforms to docs/schemas JSON Schema`, () => {
      const { schema: schemaName, payload } = data.jsonSchema;
      const full = join(schemasDir, schemaName);
      assert.ok(existsSync(full), `Missing schema file ${full}`);
      const schema = JSON.parse(readFileSync(full, 'utf8'));
      const errors = validateAgainstSchema(schema, payload);
      assert.deepEqual(errors, [], `JSON Schema errors:\n${errors.join('\n')}`);
    });
  }
}