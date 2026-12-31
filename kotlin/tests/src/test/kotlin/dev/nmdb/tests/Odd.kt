package dev.nmdb.tests.`when`

import dev.nmdb.Key
import dev.nmdb.Model

typealias Name = String

/** Names that the code from KSP needs to put between backticks. */
@Model
data class Odd(@Key val `in`: Long, val `display-name`: String, val states: Map<Name, State>) {
    enum class State { OFF, ON }
}
