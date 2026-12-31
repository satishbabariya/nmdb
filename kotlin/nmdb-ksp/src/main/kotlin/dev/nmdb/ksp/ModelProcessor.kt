package dev.nmdb.ksp

import com.google.devtools.ksp.isInternal
import com.google.devtools.ksp.isLocal
import com.google.devtools.ksp.isPrivate
import com.google.devtools.ksp.processing.CodeGenerator
import com.google.devtools.ksp.processing.Dependencies
import com.google.devtools.ksp.processing.KSPLogger
import com.google.devtools.ksp.processing.Resolver
import com.google.devtools.ksp.processing.SymbolProcessor
import com.google.devtools.ksp.processing.SymbolProcessorEnvironment
import com.google.devtools.ksp.processing.SymbolProcessorProvider
import com.google.devtools.ksp.symbol.ClassKind
import com.google.devtools.ksp.symbol.KSAnnotated
import com.google.devtools.ksp.symbol.KSClassDeclaration
import com.google.devtools.ksp.symbol.KSNode
import com.google.devtools.ksp.symbol.KSType
import com.google.devtools.ksp.symbol.KSTypeAlias
import com.google.devtools.ksp.symbol.KSValueParameter
import com.google.devtools.ksp.validate

public class ModelProcessorProvider : SymbolProcessorProvider {
    override fun create(environment: SymbolProcessorEnvironment): SymbolProcessor =
        ModelProcessor(environment.codeGenerator, environment.logger)
}

private const val MODEL = "dev.nmdb.Model"
private const val PART = "dev.nmdb.Part"

/** What the code uses from the library. */
private val imports = listOf(
    "Codecs", "Column", "ColumnsDsl", "FlagColumn", "Input", "KeyedType", "LinkColumn", "LinksColumn", "MapColumn", "NumberColumn", "OrderedColumn",
    "Output", "PartColumn", "PartType", "PartsColumn", "Place", "Property", "TextColumn", "ValuesColumn",
)

/** A mistake in a model, and where it is. */
private class Mistake(message: String, val node: KSNode) : Exception(message)

/** The simple types: the codec, the class of the column, and the codec of a sum. */
private enum class Simple(val codec: String, val column: String, val sum: String? = null) {
    LONG("long", "NumberColumn", "long"),
    INT("int", "NumberColumn", "long"),
    SHORT("short", "NumberColumn", "long"),
    FLOAT("float", "NumberColumn", "double"),
    DOUBLE("double", "NumberColumn", "double"),
    DECIMAL("decimal", "NumberColumn", "decimal"),
    INSTANT("instant", "OrderedColumn"),
    STRING("string", "TextColumn"),
    BOOLEAN("boolean", "Column"),
    BYTES("bytes", "Column"),
    UUID("uuid", "Column"),
}

private val simpleTypes = mapOf(
    "kotlin.Long" to Simple.LONG,
    "kotlin.Int" to Simple.INT,
    "kotlin.Short" to Simple.SHORT,
    "kotlin.Float" to Simple.FLOAT,
    "kotlin.Double" to Simple.DOUBLE,
    "java.math.BigDecimal" to Simple.DECIMAL,
    "java.time.Instant" to Simple.INSTANT,
    "kotlin.String" to Simple.STRING,
    "kotlin.Boolean" to Simple.BOOLEAN,
    "kotlin.ByteArray" to Simple.BYTES,
    "java.util.UUID" to Simple.UUID,
)

/** What a property has, or each element of its collection. */
private sealed interface Element {
    /** The expression for the codec of the type without `null` */
    val codec: String

    class Value(val simple: Simple) : Element {
        override val codec get() = "Codecs.${simple.codec}"
    }

    class Enum(val name: String) : Element {
        override val codec get() = "Codecs.enum($name.entries)"
    }

    class Link(val generated: String) : Element {
        override val codec get() = "Codecs.link { $generated }"
    }

    class Part(val generated: String) : Element {
        override val codec get() = "Codecs.part { $generated }"
    }
}

private class ModelProcessor(private val generator: CodeGenerator, private val logger: KSPLogger) : SymbolProcessor {
    override fun process(resolver: Resolver): List<KSAnnotated> {
        val later = mutableListOf<KSAnnotated>()
        for ((annotation, isPart) in listOf(MODEL to false, PART to true)) {
            for (symbol in resolver.getSymbolsWithAnnotation(annotation)) {
                if (!symbol.validate()) {
                    later += symbol
                    continue
                }
                try {
                    generate(symbol as KSClassDeclaration, isPart)
                } catch (mistake: Mistake) {
                    logger.error(mistake.message!!, mistake.node)
                }
            }
        }
        return later
    }

    private fun generate(type: KSClassDeclaration, isPart: Boolean) {
        if (type.classKind != ClassKind.CLASS || type.typeParameters.isNotEmpty() || type.isLocal() || type.isPrivate()) {
            throw Mistake("A model must be a class without type parameters that the file is not the only one to see", type)
        }
        val constructor = type.primaryConstructor?.takeIf { it.parameters.isNotEmpty() }
            ?: throw Mistake("A model needs a constructor with its properties", type)
        val fields = constructor.parameters.map { Field.of(it, isPart) }
        val key = fields.singleOrNull { it.isKey }
        if (!isPart && key == null) {
            throw Mistake("A model needs exactly one property with @Key", type)
        }

        val className = type.nameInCode()
        val generated = type.generatedName(isPart)
        val visibility = if (type.isInternalInside()) "internal" else "public"
        val nameInFile = type.annotation(if (isPart) PART else MODEL)!!.arguments.first().value as String
        val name = literal(nameInFile.ifEmpty { type.simpleName.asString() })
        val base = when {
            isPart -> "PartType<$className, $generated.Columns>($className::class, $name)"
            else -> "KeyedType<$className, ${key!!.type}, $generated.Columns>($className::class, $name, ${literal(key.name)}, ${key.codec})"
        }
        val packageName = type.packageName.asString()
        val code = buildString {
            appendLine("// KSP made this file from the class ${type.simpleName.asString()}.")
            appendLine("@file:Suppress(\"RedundantVisibilityModifier\", \"ktlint\")")
            appendLine()
            if (packageName.isNotEmpty()) appendLine("package ${quoted(packageName)}\n")
            // A name with its own import comes before a class of the program with that name.
            for (used in imports) appendLine("import dev.nmdb.$used")
            appendLine()
            appendLine("$visibility object $generated : $base {")
            appendLine("    @ColumnsDsl")
            appendLine("    public class Columns internal constructor(place: Place) {")
            for (field in fields) appendLine("        public val `${field.name}` = ${field.column}")
            appendLine("    }\n")
            appendLine("    override fun columns(place: Place): Columns = Columns(place)\n")
            fields.forEachIndexed { index, field -> appendLine("    private val codec$index = ${field.codec}") }
            appendLine()
            appendLine("    override val properties: List<Property> = listOf(")
            fields.forEachIndexed { index, field -> appendLine("        Property(${literal(field.name)}, codec$index${field.flags}),") }
            appendLine("    )\n")
            appendLine("    override fun write(output: Output, value: $className) {")
            fields.forEachIndexed { index, field -> appendLine("        codec$index.write(output, value.`${field.name}`)") }
            appendLine("    }\n")
            appendLine("    override fun read(input: Input): $className = $className(")
            fields.forEachIndexed { index, field -> appendLine("        `${field.name}` = codec$index.read(input),") }
            appendLine("    )")
            if (key != null) appendLine("\n    override fun keyOf(value: $className): ${key.type} = value.`${key.name}`")
            appendLine("}")
        }
        generator.createNewFile(Dependencies(false, type.containingFile!!), packageName, generated).use { it.write(code.toByteArray()) }
    }
}

/** A property of a model. */
private class Field(
    val name: String,
    /** The type in Kotlin. It is only used for the key. */
    val type: String,
    val codec: String,
    val column: String,
    val isKey: Boolean,
    val flags: String,
) {
    companion object {
        fun of(parameter: KSValueParameter, isPart: Boolean): Field {
            val name = parameter.name!!.asString()
            if (!parameter.isVal && !parameter.isVar) throw Mistake("$name must be a property: put val before it", parameter)
            val type = parameter.type.resolve().withoutAlias()
            val typeName = type.declaration.qualifiedName?.asString()
            val isKey = parameter.annotation("dev.nmdb.Key") != null
            val isIndexed = parameter.annotation("dev.nmdb.Index") != null
            val isFullText = parameter.annotation("dev.nmdb.FullText") != null
            val oldName = parameter.annotation("dev.nmdb.OldName")?.arguments?.first()?.value as String?
            val place = "place, ${literal(name)}"

            val collection = when (typeName) {
                "kotlin.collections.List" -> "list"
                "kotlin.collections.Set" -> "set"
                "kotlin.collections.Map" -> "map"
                else -> null
            }
            val elementType = if (collection == null) type else type.arguments.last().type!!.resolve().withoutAlias()
            val element = elementOf(elementType, parameter)
            val isObject = element is Element.Link || element is Element.Part
            val isOptional = elementType.isMarkedNullable
            val elementCodec = if (isOptional) "Codecs.optional(${element.codec})" else element.codec

            if (collection != null) {
                if (type.isMarkedNullable) throw Mistake("$name can be empty, but not null", parameter)
                if (isObject && isOptional) throw Mistake("The elements of $name cannot be null", parameter)
                if (collection == "map" && type.arguments.first().type!!.resolve().withoutAlias().declaration.qualifiedName?.asString() != "kotlin.String") {
                    throw Mistake("The keys of $name must be a String", parameter)
                }
                if (collection == "set" && element is Element.Part) throw Mistake("$name must be a List: parts are never the same", parameter)
            } else if (isObject && !isOptional) {
                val why = if (element is Element.Link) "its object can be deleted" else "older objects have none"
                throw Mistake("$name must be able to be null, because $why", parameter)
            }
            val isSimple = collection == null && !isObject
            if (isKey) {
                val canBeKey = element is Element.Value && element.simple in listOf(Simple.LONG, Simple.INT, Simple.SHORT, Simple.STRING, Simple.UUID)
                if (isPart) throw Mistake("A part has no key", parameter)
                if (!isSimple || isOptional || !canBeKey) throw Mistake("A key must be a Long, an Int, a Short, a String or a UUID", parameter)
                if (isIndexed || isFullText) throw Mistake("A key is found without another index", parameter)
            }
            val isText = element is Element.Value && element.simple == Simple.STRING
            if (isFullText && (!isSimple || !isText)) throw Mistake("Only a String can have @FullText", parameter)
            if (isFullText && isIndexed) throw Mistake("A property has only one index", parameter)
            val canHaveIndex = isSimple && (element is Element.Enum || element is Element.Value && element.simple in listOf(
                Simple.LONG, Simple.INT, Simple.SHORT, Simple.STRING, Simple.BOOLEAN, Simple.INSTANT, Simple.UUID,
            ))
            if (isIndexed && !canHaveIndex) throw Mistake("A property of this type cannot have an index", parameter)

            val column = when (element) {
                is Element.Link -> when (collection) {
                    null -> "LinkColumn($place, ${element.generated})"
                    "map" -> "MapColumn.keys($place)"
                    else -> "LinksColumn($place, ${element.generated})"
                }
                is Element.Part -> when (collection) {
                    null -> "PartColumn($place, ${element.generated})"
                    "map" -> "MapColumn.keys($place)"
                    else -> "PartsColumn($place, ${element.generated})"
                }
                else -> {
                    val simple = (element as? Element.Value)?.simple
                    when (collection) {
                        "map" -> {
                            val function = when {
                                simple == Simple.STRING -> "texts"
                                simple == Simple.INSTANT || simple?.sum != null -> "ordered"
                                else -> "values"
                            }
                            "MapColumn.$function($place, Codecs.optional(${element.codec}))"
                        }
                        null -> when {
                            simple == null -> "Column($place, $elementCodec)"
                            simple == Simple.BOOLEAN && !isOptional -> "FlagColumn($place, $elementCodec)"
                            simple.sum != null -> "NumberColumn($place, $elementCodec, Codecs.${simple.sum})"
                            else -> "${simple.column}($place, $elementCodec)"
                        }
                        else -> "ValuesColumn($place, $elementCodec)"
                    }
                }
            }
            val flags = buildString {
                if (oldName != null) append(", oldName = ${literal(oldName)}")
                if (isKey) append(", isKey = true")
                if (isIndexed) append(", isIndexed = true")
                if (isFullText) append(", isFullText = true")
            }
            val codec = if (collection == null) elementCodec else "Codecs.$collection($elementCodec)"
            return Field(name, typeName ?: "", codec, column, isKey, flags)
        }

        private fun elementOf(type: KSType, node: KSNode): Element {
            val declaration = type.declaration as? KSClassDeclaration
            val name = declaration?.qualifiedName?.asString() ?: throw Mistake("The type of the property is not known", node)
            simpleTypes[name]?.let { return Element.Value(it) }
            if (declaration.classKind == ClassKind.ENUM_CLASS) return Element.Enum(declaration.nameInCode())
            if (declaration.annotation(PART) != null) return Element.Part(declaration.generatedQualifiedName(true))
            if (name == "dev.nmdb.Link") {
                val target = type.arguments.single().type?.resolve()?.withoutAlias()?.declaration as? KSClassDeclaration
                if (target?.annotation(MODEL) == null) throw Mistake("A Link must be to a class with @Model", node)
                return Element.Link(target.generatedQualifiedName(false))
            }
            if (declaration.annotation(MODEL) != null) {
                throw Mistake("Another object is a link: Link<${declaration.simpleName.asString()}>?", node)
            }
            throw Mistake("A property cannot have the type $name", node)
        }
    }
}

/** `NoteModel` for `Note`, and `OuterInnerModel` for `Outer.Inner`. */
private fun KSClassDeclaration.generatedName(isPart: Boolean): String {
    val names = generateSequence(this) { it.parentDeclaration as? KSClassDeclaration }.map { it.simpleName.asString() }.toList()
    return names.reversed().joinToString("") + if (isPart) "PartType" else "Model"
}

private fun KSClassDeclaration.generatedQualifiedName(isPart: Boolean): String =
    quoted(listOf(packageName.asString(), generatedName(isPart)).filter { it.isNotEmpty() }.joinToString("."))

private fun KSClassDeclaration.nameInCode(): String = quoted(qualifiedName!!.asString())

/** A name with packages, in which each part can be a word of Kotlin. */
private fun quoted(name: String): String = name.split('.').joinToString(".") { "`$it`" }

private fun KSClassDeclaration.isInternalInside(): Boolean =
    generateSequence(this) { it.parentDeclaration as? KSClassDeclaration }.any { it.isInternal() }

private fun KSAnnotated.annotation(name: String) =
    annotations.find { it.annotationType.resolve().declaration.qualifiedName?.asString() == name }

private fun KSType.withoutAlias(): KSType {
    var type = this
    while (true) {
        val alias = type.declaration as? KSTypeAlias ?: return type
        val real = alias.type.resolve()
        type = if (type.isMarkedNullable) real.makeNullable() else real
    }
}

/** The text as a literal of Kotlin. */
private fun literal(text: String): String =
    "\"" + text.replace("\\", "\\\\").replace("\"", "\\\"").replace("$", "\\$") + "\""
