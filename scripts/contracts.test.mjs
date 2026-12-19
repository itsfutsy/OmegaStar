import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import ts from "typescript";

const source = (name) => readFileSync(new URL("../" + name, import.meta.url), "utf8");
const types = ts.createSourceFile("types.ts", source("src/api/types.ts"), ts.ScriptTarget.Latest, true);
const commands = types.statements.find((s) => ts.isTypeAliasDeclaration(s) && s.name.text === "Commands").type.members;
const functions = source("src-tauri/src/commands.rs");
const registry = source("src-tauri/src/lib.rs").split("tauri::generate_handler![")[1].split("]")[0];

test("desktop commands and their arguments match the typed preview contract", () => {
  const expected = commands.map((c) => c.name.text).sort();
  const registered = [...registry.matchAll(/commands::(\w+)/g)].map((m) => m[1]);
  assert.deepEqual(registered.sort(), expected);
  const definitions = [...functions.matchAll(/#\[tauri::command\]\s+pub (?:async )?fn (\w+)\(([^)]*)\)/g)];
  assert.deepEqual(definitions.map(([, name]) => name).sort(), expected);

  for (const [, name, params] of definitions) {
    const command = commands.find((c) => c.name.text === name);
    const args = command.type.members.find((m) => m.name.text === "args").type;
    const keys = ts.isTypeLiteralNode(args) ? args.members.map((m) => m.name.text) : [];
    // Tauri supplies the app and managed state and converts incoming names to camel case.
    const inputs = [...params.matchAll(/(\w+):\s*\[?(\w+)/g)]
      .filter(([, , t]) => !["AppHandle", "O", "State"].includes(t))
      .map(([, key]) => key.replace(/_(\w)/g, (_, c) => c.toUpperCase()));
    assert.deepEqual(inputs.sort(), keys.sort(), name);
  }
});
