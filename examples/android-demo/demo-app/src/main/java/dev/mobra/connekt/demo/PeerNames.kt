package dev.mobra.connekt.demo

import kotlin.random.Random

/**
 * Pool of 100 unique common English first names used to give every connected
 * phone instance a friendly, readable identity on the topology map.
 */
object PeerNames {
    val POOL: List<String> = listOf(
        "Aaron", "Abigail", "Adam", "Aiden", "Alex",
        "Alice", "Amber", "Amelia", "Andrew", "Anna",
        "Aria", "Arthur", "Atlas", "Audrey", "Austin",
        "Bella", "Ben", "Blake", "Caleb", "Camila",
        "Carter", "Chloe", "Clara", "Cole", "Connor",
        "Cora", "Daniel", "David", "Diana", "Dylan",
        "Elena", "Eli", "Elijah", "Ella", "Ellie",
        "Emily", "Emma", "Eric", "Ethan", "Eva",
        "Evan", "Evelyn", "Felix", "Finn", "Gabriel",
        "Grace", "Hannah", "Harper", "Hazel", "Henry",
        "Hunter", "Iris", "Isaac", "Isabel", "Ivy",
        "Jack", "Jacob", "Jade", "James", "Jasper",
        "Jason", "Jordan", "Julia", "Julian", "Kai",
        "Kate", "Kevin", "Landon", "Layla", "Leo",
        "Liam", "Lily", "Logan", "Lucas", "Lucy",
        "Luke", "Luna", "Lydia", "Mason", "Mateo",
        "Max", "Maya", "Mia", "Mila", "Miles",
        "Naomi", "Nathan", "Noah", "Nora", "Oliver",
        "Olivia", "Oscar", "Owen", "Parker", "Quinn",
        "Riley", "Ruby", "Ryan", "Sofia", "Zoe",
    )

    fun pickRandom(excluding: Set<String> = emptySet()): String {
        val taken = excluding.map { it.lowercase() }.toSet()
        val candidates = POOL.filter { it.lowercase() !in taken }
        val source = if (candidates.isNotEmpty()) candidates else POOL
        return source[Random.nextInt(source.size)]
    }
}
