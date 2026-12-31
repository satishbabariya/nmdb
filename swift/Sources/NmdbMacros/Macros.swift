import SwiftCompilerPlugin
import SwiftDiagnostics
import SwiftSyntax
import SwiftSyntaxBuilder
import SwiftSyntaxMacros

@main
struct NmdbPlugin: CompilerPlugin {
    let providingMacros: [any Macro.Type] = [ModelMacro.self, PartMacro.self, MarkerMacro.self]
}

/// A mistake in a model.
struct Mistake: DiagnosticMessage {
    let message: String

    var diagnosticID: MessageID { MessageID(domain: "nmdb", id: "model") }
    var severity: DiagnosticSeverity { .error }

    static func at(_ node: some SyntaxProtocol, _ message: String) -> DiagnosticsError {
        DiagnosticsError(diagnostics: [Diagnostic(node: Syntax(node), message: Mistake(message: message))])
    }
}

/// `@Index` and others: the macro of the struct reads them.
public struct MarkerMacro: PeerMacro {
    public static func expansion(
        of node: AttributeSyntax,
        providingPeersOf declaration: some DeclSyntaxProtocol,
        in context: some MacroExpansionContext
    ) throws -> [DeclSyntax] {
        []
    }
}

public struct ModelMacro: MemberMacro, ExtensionMacro {
    public static func expansion(
        of node: AttributeSyntax,
        providingMembersOf declaration: some DeclGroupSyntax,
        conformingTo protocols: [TypeSyntax],
        in context: some MacroExpansionContext
    ) throws -> [DeclSyntax] {
        try Structure(node, declaration, isPart: false).members
    }

    public static func expansion(
        of node: AttributeSyntax,
        attachedTo declaration: some DeclGroupSyntax,
        providingExtensionsOf type: some TypeSyntaxProtocol,
        conformingTo protocols: [TypeSyntax],
        in context: some MacroExpansionContext
    ) throws -> [ExtensionDeclSyntax] {
        // The other function reports the mistakes.
        guard let structure = try? Structure(node, declaration, isPart: false) else { return [] }
        return [structure.extension(of: type)]
    }
}

public struct PartMacro: MemberMacro, ExtensionMacro {
    public static func expansion(
        of node: AttributeSyntax,
        providingMembersOf declaration: some DeclGroupSyntax,
        conformingTo protocols: [TypeSyntax],
        in context: some MacroExpansionContext
    ) throws -> [DeclSyntax] {
        try Structure(node, declaration, isPart: true).members
    }

    public static func expansion(
        of node: AttributeSyntax,
        attachedTo declaration: some DeclGroupSyntax,
        providingExtensionsOf type: some TypeSyntaxProtocol,
        conformingTo protocols: [TypeSyntax],
        in context: some MacroExpansionContext
    ) throws -> [ExtensionDeclSyntax] {
        // The other function reports the mistakes.
        guard let structure = try? Structure(node, declaration, isPart: true) else { return [] }
        return [structure.extension(of: type)]
    }
}

/// A stored property.
private struct Field {
    /// The name as in the code, maybe with backticks
    let written: String
    let type: String
    let flags: String
    /// Who can see the property, with a space after it, or empty. Its type can be one that others do not see.
    let access: String

    var name: String { written.filter { $0 != "`" } }
}

/// A struct with one of the macros.
private struct Structure {
    let nameInFile: String
    /// With a space after it, or empty
    let access: String
    let isPart: Bool
    let fields: [Field]

    init(_ node: AttributeSyntax, _ declaration: some DeclGroupSyntax, isPart: Bool) throws {
        guard let structure = declaration.as(StructDeclSyntax.self) else {
            throw Mistake.at(node, "Only a struct can be a model")
        }
        if let generics = structure.genericParameterClause {
            throw Mistake.at(generics, "A model cannot have type parameters")
        }
        fields = try structure.memberBlock.members.flatMap { try storedProperties($0.decl, isPart: isPart) }
        if fields.isEmpty {
            throw Mistake.at(node, "A model needs properties")
        }
        if !isPart && !fields.contains(where: { $0.name == "id" }) {
            throw Mistake.at(node, "A model needs a property id, such as: var id = UUID()")
        }
        let modifier = structure.modifiers.first { ["public", "package"].contains($0.name.text) }
        access = modifier.map { $0.name.text + " " } ?? ""
        nameInFile = argument(of: node).flatMap { $0.isEmpty ? nil : $0 } ?? structure.name.text
        self.isPart = isPart
    }

    private func lines(_ line: (Field) -> String) -> String {
        fields.map(line).joined(separator: "\n")
    }

    /// All that has the types of the properties. In the extension, a type beside the struct would not be found, or another one with its name.
    var members: [DeclSyntax] {
        [
            """
            \(raw: access)struct Columns {
                \(raw: lines { "\($0.access)let \($0.written): Nmdb.Column<\($0.type)>" })
                init(at place: Nmdb.Place) {
                    \(raw: lines { "self.\($0.written) = Nmdb.Column(place, \(literal($0.name)))" })
                }
            }
            """,
            """
            \(raw: access)static var databaseProperties: [Nmdb.Property] {
                [
                    \(raw: lines { "Nmdb.Property(\(literal($0.name)), (\($0.type)).self\($0.flags))," })
                ]
            }
            """,
        ]
    }

    /// The initializer is not in the struct, which would lose the one with all properties then.
    func `extension`(of type: some TypeSyntaxProtocol) -> ExtensionDeclSyntax {
        let code: DeclSyntax = """
            extension \(raw: type.trimmedDescription): Nmdb.\(raw: isPart ? "DatabasePart" : "DatabaseModel") {
                \(raw: access)static func columns(at place: Nmdb.Place) -> Columns {
                    Columns(at: place)
                }
                \(raw: access)static var databaseName: String {
                    \(raw: literal(nameInFile))
                }
                \(raw: access)init(\(raw: isPart ? "properties" : "from") input: inout Nmdb.Input) throws {
                    \(raw: lines { "self.\($0.written) = try input.next()" })
                }
                \(raw: access)func writeProperties(to output: inout Nmdb.Output) {
                    \(raw: lines { "output.add(self.\($0.written))" })
                }
            }
            """
        return code.cast(ExtensionDeclSyntax.self)
    }
}

private func storedProperties(_ declaration: DeclSyntax, isPart: Bool) throws -> [Field] {
    guard let variable = declaration.as(VariableDeclSyntax.self) else { return [] }
    if variable.modifiers.contains(where: { ["static", "class", "lazy"].contains($0.name.text) }) { return [] }

    let levels = ["public", "package", "internal", "fileprivate", "private"]
    // `private(set)` is about something else.
    let modifier = variable.modifiers.first { $0.detail == nil && levels.contains($0.name.text) }
    let access = modifier.map { $0.name.text + " " } ?? ""
    var flags = ""
    var isIndexed = false
    for case .attribute(let attribute) in variable.attributes {
        switch attribute.attributeName.trimmedDescription.split(separator: ".").last {
        case "Index", "FullText":
            if isIndexed {
                throw Mistake.at(attribute, "A property has only one index")
            }
            isIndexed = true
            flags += attribute.attributeName.trimmedDescription.hasSuffix("Index") ? ", isIndexed: true" : ", isFullText: true"
        case "OldName":
            guard let name = argument(of: attribute) else {
                throw Mistake.at(attribute, "The old name must be a text without other values in it")
            }
            flags += ", oldName: \(literal(name))"
        default:
            break
        }
    }

    var fields: [Field] = []
    // In `var x, y: Int`, the type is only at the end.
    var laterType: TypeSyntax?
    for binding in variable.bindings.reversed() {
        if let accessors = binding.accessorBlock?.accessors {
            // A property that only watches its changes is a stored one.
            guard case .accessors(let list) = accessors,
                  list.allSatisfy({ ["willSet", "didSet"].contains($0.accessorSpecifier.text) })
            else { continue }
        }
        guard let pattern = binding.pattern.as(IdentifierPatternSyntax.self) else {
            throw Mistake.at(binding, "Each property of a model needs its own name")
        }
        let written = pattern.identifier.text
        if variable.bindingSpecifier.text == "let" && binding.initializer != nil {
            throw Mistake.at(binding, "A property with let and a value cannot be read from the database. Use var")
        }
        laterType = binding.typeAnnotation?.type ?? (binding.initializer == nil ? laterType : nil)
        guard let type = laterType?.trimmedDescription ?? binding.initializer.flatMap({ typeOf($0.value) }) else {
            throw Mistake.at(binding, "The property needs its type, such as: var \(written): String")
        }
        let isKey = !isPart && written.filter { $0 != "`" } == "id"
        if isKey && isIndexed {
            throw Mistake.at(binding, "The id is found without another index")
        }
        // The key comes first in the arguments of `Property`.
        fields.append(Field(written: written, type: withoutBang(type), flags: (isKey ? ", isKey: true" : "") + flags, access: access))
    }
    return fields.reversed()
}

/// The text as a literal of Swift.
private func literal(_ text: String) -> String {
    StringLiteralExprSyntax(content: text).description
}

/// `T!` is an optional.
private func withoutBang(_ type: String) -> String {
    type.hasSuffix("!") ? type.dropLast() + "?" : type
}

/// The type of a value that says it: `UUID()`, `""`, `0`, `0.5` or `false`.
private func typeOf(_ value: ExprSyntax) -> String? {
    if value.is(StringLiteralExprSyntax.self) { return "String" }
    if value.is(IntegerLiteralExprSyntax.self) { return "Int" }
    if value.is(FloatLiteralExprSyntax.self) { return "Double" }
    if value.is(BooleanLiteralExprSyntax.self) { return "Bool" }
    if let call = value.as(FunctionCallExprSyntax.self), let name = call.calledExpression.as(DeclReferenceExprSyntax.self)?.baseName.text,
       name.first?.isUppercase == true {
        return name
    }
    return nil
}

/// The text in `@OldName("text")`.
private func argument(of attribute: AttributeSyntax) -> String? {
    guard case .argumentList(let arguments) = attribute.arguments else { return nil }
    return arguments.first?.expression.as(StringLiteralExprSyntax.self)?.representedLiteralValue
}
