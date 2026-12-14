# OpenIdea-MybatisX
MyBatisX plugin adapted for OpenIDEA (Rust/WebAssembly). The local IntelliJ MyBatisX 1.8.0
plugin is the behavior baseline; OpenIDEA interactions may differ.

## Mapper XML class-name navigation

Put the caret on a Java class name in `resultMap type`, statement `resultType`/`parameterType`,
`collection ofType`, or `javaType`, then invoke Go to Definition. It searches project Java
symbols and matching source filenames, validates package names for fully qualified types, and
returns the class declaration location. Simple names may produce multiple targets; missing
classes return no target.

Verified in OpenIDEA after rebuilding: `resultType` in `AreaMapper.xml` jumps to the
`ProvincePo.java` class declaration; the `selectProvince` statement id jumps to the Java method.

## Other features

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
- Commands: Mapper tree view, statement/Mapper XML/@Param/CRUD/database code generation,
  SQL formatting, and a Search Everywhere category.
- Plugin and `*Mapper.xml` file icons (`icons/`, light and dark variants). The plugin icon is
  a bird mark traced from the approved artwork and kept under the 16 KiB icon limit.

## Performance notes

Editor providers in OpenIDEA get a 50 ms soft budget (500 ms hard). Definition lookups
therefore resolve XML through the host's index — `search_text` on the namespace first,
then same-named files — instead of reading every XML in the project. Parsing is
byte-length preserving, so multi-byte comments never shift offsets.

## Build

```sh
cargo test                  # unit tests
openidea-plugin build .     # wasm32-wasip2 build to dist/
openidea-plugin link .      # load into OpenIDEA for development
```

## Known gaps

- OpenIDEA resolves Go to Definition on a Java method declaration as Find Usages before
  the plugin is consulted. The equivalent `MyBatisX: 跳转到 Mapper / XML` command has been
  verified to open the matching XML statement id (`selectProvince` at `AreaMapper.xml:6`).
  Gutter arrows do not reliably appear on every method line, so clicking them is unverified.
- Search Everywhere is verified live: `selectProvince` returns the Java method and the XML
  statement, and each opens `AreaMapper.java:21` / `AreaMapper.xml:6`. The earlier 2-second
  timeout came from scanning the whole project; candidates now come from the host index.
- Completion, diagnostics, `@Param` quick-fix edits, SQL/XML formatting, generated files and
  existing-XML reuse pass isolated MockHost tests. The MyBatisX tool window and the view icon
  in the right toolbar are verified in the IDE.
- Rename edits are verified by replaying them onto both files in tests (Java→XML and
  XML→Java); the IDE shows the inline rename prompt. Applying a rename through the IDE
  dialog and the new XML snippets were not confirmed, because the dialog and scratch-file
  automation did not take effect in the test window.
- No persistent constant-time class index; definitions resolve at query time.
- Smart JPA generation is limited to method-name parsing, not the full upstream dialog; the
  host offers no multi-field dialog API for a closer port.
- `Maven`/`Gradle` integration and live template files are not implemented.
- Kotlin mapper interfaces are not supported (Java only).
