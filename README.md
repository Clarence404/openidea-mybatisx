# MyBatisX-R

MyBatisX-R is a Rust/WebAssembly adaptation of MyBatisX for OpenIDEA. The locally installed
IntelliJ MyBatisX 1.8.0 plugin is the behavior baseline for editor providers. The Web panel
follows the OpenIDEA MyBatisCodeHelperPro layout, with the attribution recorded in `NOTICE`.
Some OpenIDEA interactions differ from IntelliJ.

## Mapper XML class-name navigation

Put the caret on a Java class name in `resultMap type`, statement `resultType`/`parameterType`,
`collection ofType`, or `javaType`, then invoke Go to Definition. It searches project Java
symbols and matching source filenames, validates package names for fully qualified types, and
returns the class declaration location. Simple names may produce multiple targets; missing
classes return no target.

Verified in OpenIDEA after rebuilding: `resultType` in `AreaMapper.xml` jumps to the
`ProvincePo.java` class declaration; the `selectProvince` statement id jumps to the Java method.

## Editor features

- Mapper interface ↔ XML navigation, gutter line markers, and statement-id jumps.
- `#{param}` in XML jumps to the Java parameter or entity field; `column=` jumps to the
  entity field.
- Completion for XML tags, class names, parameter names, and entity fields.
- Inspections for missing namespace, unmatched statement ids, and unresolvable parameters.
- Quick fixes: generate SQL for `@Select`-style annotations, generate `@Param` annotations.
- Rename: renaming a Mapper method also renames its XML statement id (and the reverse); the
  IDE's own rename still covers Java call sites.
- SQL injection: statement bodies in Mapper XML (including `if`/`foreach` branches) and the
  SQL of `@Select`/`@Insert`/`@Update`/`@Delete` are injected as `sql` for highlighting.
- Snippets (`snippets/mybatis-xml.json`): `select`, `insert`, `update`, `delete`,
  `resultMap`, `foreach`, `if` for XML.

## Web panel

The left-side MyBatisX-R Web panel has five tabs.

- Mapper navigation tab: left Mapper/method tree with an issues-only filter, and a right
  method/XML detail pane with parameter, return type, statement body, file paths and jump
  buttons.
- SQL log tab: typed parameter restoration, clipboard import, ignored tables, per-statement
  copy, Output tab export, optional execution against a connected data source, and query
  results. Reading and execution remain user-triggered.
- Code generation tab: connected source/schema/table selection, live column metadata,
  generation settings, file preview, and generation. Existing non-entity files are never
  overwritten; existing entities are merged field-by-field after confirmation.
- Dynamic SQL tab: statement selection, JSON parameters, local evaluation of
  `if`/`choose`/`where`/`set`/`trim`/`foreach`/`include`, SQL copy, Output export and optional
  execution against a connected source.
- Templates tab: six persisted templates (Entity, Mapper, XML, Service, Service Impl,
  Controller), variable reference, rendered preview and reset-to-default. Custom templates
  apply to newly created files.

The panel stores settings and templates through the plugin storage capability. Database
metadata is loaded only after a source, schema, or table is selected.

## Mapper XML SQL runner

Every `<select>` statement in a Mapper XML file receives a `run` gutter action. The hidden
`MyBatisX-R: 运行当前 SQL` command provides the same flow when invoked with a statement id.

1. Place the caret inside a `<select>` statement or click its gutter action.
2. Choose one of the discovered non-production Spring/MyBatis configuration files in the
   parameter dialog. The runner checks `application*` and `bootstrap*` files with `yml`,
   `yaml`, `properties`, or `toml` extensions. Any path component containing `prod`, in any
   letter case, is excluded.
3. Fill the collected `#{...}` and dynamic-test parameters. The form supports text, number,
   boolean, `NULL`, and JSON array values. `foreach` collection parameters are recognized as
   arrays, while loop-local `item` and `index` names are not shown as external parameters.
4. Confirm the run. The runner renders supported `if`, `choose`, `where`, `set`, `trim`,
   `foreach`, and `include` nodes, creates or reuses a host data source, and opens a result
   table. The result view shows columns, up to 100 rows, execution time, the active config,
   and a copy-SQL action.

The runner accepts common JDBC URLs for MySQL/MariaDB, PostgreSQL, Oracle, SQL Server,
ClickHouse, and SQLite. Usernames and passwords are passed to the host's secure credential
store. Credentials are not written to ordinary plugin settings or log messages.

Only a single read-only `SELECT` or `WITH` query can run from this Mapper XML entry. `${...}`
text interpolation, write and DDL keywords, multiple statements, executable SQL comments, and
row-lock clauses such as `FOR UPDATE` are rejected before the host query API is called. SQL
execution is always started by an explicit user action.

## Commands and resources

Commands include statement/Mapper XML/@Param/CRUD/database code generation, SQL formatting,
clipboard SQL-log restoration, static SQL preview, Mapper/XML counterpart navigation, and an
OpenIDEA Search Everywhere category. `MyBatisX-R: 预览当前静态 SQL` accepts an optional JSON
object argument, substitutes scalar `#{}`/`${}` values, and copies the result. Unsupported
OGNL and dynamic tags are rejected.

XML snippets are defined in `snippets/mybatis-xml.json` for `select`, `insert`, `update`,
`delete`, `resultMap`, `foreach`, and `if`. Plugin and `*Mapper.xml` file icons are provided
in light and dark variants under `icons/`.

## Performance notes

Editor providers in OpenIDEA get a 50 ms soft budget (500 ms hard). Definition lookups
therefore resolve XML through the host's index — `search_text` on the namespace first,
then same-named files — instead of reading every XML in the project. Parsing is
byte-length preserving, so multi-byte comments never shift offsets.

## Build

```sh
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
openidea-plugin check .     # validate manifest and capabilities
openidea-plugin build .     # compile wasm32-wasip2 into dist/
openidea-plugin link .      # reload this folder in OpenIDEA for development
```

`dist/` is generated by the build command and must not be committed. Before changing the
manifest engine range, confirm that `openidea-plugin --version` reports plugin API 1.22.

## Capabilities

- `project.read`, `editor.read`, `editor.write`, and `storage` are required to resolve
  Mapper/XML symbols, apply quick fixes and renames in the editor, and persist panel
  settings and templates.
- `project.write` (optional, high risk) is used when generating Mapper XML or database code
  (creating missing files and merging existing entities without overwriting non-entity files),
  and only to strip a leftover empty `data-source = []` entry in `.openidea/data-sources.toml`
  when rebuilding a plugin data source fails with the host empty-array validation error.
- `database.schema` (optional) reads table and column metadata for the source selected in the
  Code Generation tab and resolves non-sensitive connected data source IDs for Mapper XML SQL
  execution.
- `database.query` (optional, high risk) is used only when the user clicks Execute SQL in the
  SQL Log / Dynamic SQL tabs or runs a `<select>` statement from Mapper XML. The plugin never
  executes SQL automatically; the Mapper XML runner is restricted to `SELECT` statements.
- `database.sources` (optional) is used only when the user runs a `<select>` statement from
  Mapper XML. It reads user-selected non-`prod` `application*`/`bootstrap*` project configs and
  stores credentials in the host's secure credential storage rather than plain settings.
- `run.output` (optional) is used only when the user exports restored or preview SQL to the
  Output panel.
- `clipboard` and `clipboard.read` (optional) are used only by the explicit clipboard import
  and copy actions; the plugin does not poll clipboard contents in the background.

## Known gaps

- OpenIDEA resolves Go to Definition on a Java method declaration as Find Usages before
  the plugin is consulted. The equivalent `MyBatisX-R: 跳转到 Mapper / XML` command has been
  verified to open the matching XML statement id (`selectProvince` at `AreaMapper.xml:6`).
  Gutter arrows do not reliably appear on every method line, so clicking them is unverified.
- Search Everywhere is verified live: `selectProvince` returns the Java method and the XML
  statement, and each opens `AreaMapper.java:21` / `AreaMapper.xml:6`. The earlier 2-second
  timeout came from scanning the whole project; candidates now come from the host index.
- Completion, diagnostics, `@Param` quick-fix edits, SQL/XML formatting, generated files and
  existing-XML reuse pass isolated MockHost tests. The earlier native MyBatisX tool window
  and right-toolbar icon were verified in the IDE.
- Rename edits are verified by replaying them onto both files in tests (Java→XML and
  XML→Java); the IDE shows the inline rename prompt. Applying a rename through the IDE
  dialog and the new XML snippets were not confirmed, because the dialog and scratch-file
  automation did not take effect in the test window.
- The five-tab Web panel was rebuilt and reloaded in OpenIDEA. Mapper tree/detail,
  CodeGen empty-state handling and Template preview were verified live. The Dynamic SQL
  list and parameter controls render; a full render-button click was not captured by the
  automated UI run, so that end-to-end click remains unverified. Code generation needs
  `database.schema`; executing SQL from SQL log or dynamic SQL needs `database.query`.
- The new Mapper XML `<select>` gutter action, parameter dialog, non-production config
  discovery, and result dialog have unit coverage. A complete live click-through against a
  connected database still needs verification in OpenIDEA.
- No persistent constant-time class index; definitions resolve at query time.
- Smart JPA generation is limited to method-name parsing, not the full upstream dialog; the
  host offers no multi-field dialog API for a closer port.
- `Maven`/`Gradle` integration and on-disk live template files are not implemented; custom
  templates are stored in plugin storage.
- Kotlin mapper interfaces are not supported (Java only).
