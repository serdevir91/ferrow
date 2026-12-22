package com.erdevirlabs.ferrow

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class NotesFileTest {
    @get:Rule val dir = TemporaryFolder()

    @Test fun missingFileIsAnEmptyList() {
        assertEquals(0, NotesFile.read(java.io.File(dir.root, "notes.json"))?.size)
    }

    @Test fun damagedFileIsNeverOverwritten() {
        val f = java.io.File(dir.root, "notes.json").apply { writeText("[{\"text\":\"half a no") }
        assertNull(NotesFile.read(f))
        NotesFile.write(f, emptyList())
        assertNotNull(NotesFile.read(f))
        val kept = dir.root.listFiles()!!.single { it.name.startsWith("notes-damaged-") }
        assertTrue(kept.readText().contains("half a no"))
    }
}
