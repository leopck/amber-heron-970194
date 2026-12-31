// Markdown blocks as the core parses them (crates/core/src/markdown): text with style ranges, ready to lay out.
package com.agenthub.kit.model

/** Bits of crates/core's `Style`. */
@JvmInline
value class TextStyle(val bits: Int) {
    operator fun contains(other: TextStyle): Boolean = bits and other.bits == other.bits

    companion object {
        val Plain = TextStyle(0)
        val Bold = TextStyle(1)
        val Italic = TextStyle(2)
        val Strike = TextStyle(4)
        val Code = TextStyle(8)
        val Link = TextStyle(16)
    }
}

/** `start`/`end` are UTF-16 offsets into the text (the bridge converts the core's byte offsets once). */
data class Span(val start: Int, val end: Int, val style: TextStyle, val link: Int?)

data class Inline(val text: String, val spans: List<Span>, val links: List<String>)

enum class TokenKind { Keyword, Type, String, Number, Comment, Function, Constant, Attribute, Inserted, Deleted }

data class Token(val start: Int, val end: Int, val kind: TokenKind)

enum class Align { None, Left, Center, Right }

data class ListItem(val task: Boolean?, val blocks: List<Block>)

sealed interface Block {
    data class Paragraph(val text: Inline) : Block
    data class Heading(val level: Int, val text: Inline) : Block
    data class Code(val lang: String?, val text: String, val tokens: List<Token>, val firstLine: Int) : Block
    data class Bullets(val start: Long?, val items: List<ListItem>) : Block
    data class Quote(val blocks: List<Block>) : Block
    data class Table(val align: List<Align>, val header: List<Inline>?, val rows: List<List<Inline>>) : Block
    data class Image(val url: String, val alt: String, val title: String) : Block
    data object Rule : Block
    /** An `agenthub-question` block: the agent asks the person to choose. */
    data class Question(val question: String, val options: List<String>) : Block
}
