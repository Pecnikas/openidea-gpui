package com.example.library

import org.koin.core.annotation.Single

interface Notices {
    fun send(text: String)
}

// Found by the Koin compiler plugin, which this project does not apply: `Library` asks for it lazily.
@Single
class MailNotices : Notices {
    override fun send(text: String) = println("mail: $text")
}
