package wiki.locker.remote

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import wiki.locker.remote.core.HostKey
import wiki.locker.remote.core.Listing
import wiki.locker.remote.core.Remote
import wiki.locker.remote.core.Service
import wiki.locker.remote.core.Trouble
import wiki.locker.remote.core.demoMachine
import java.io.File
import wiki.locker.remote.core.Log as ServiceLog
import wiki.locker.remote.core.Inventory as MachineView

data class Draft(val name: String = "", val address: String = "", val port: String = "22", val user: String = "")

sealed interface Screen {
    data object Home : Screen
    data object Add : Screen
    data class Verify(val draft: Draft, val seen: HostKey) : Screen
    data class Machine(val index: Int) : Screen
    data class Logs(val index: Int, val service: Service) : Screen
}

sealed interface Load<out T> {
    data object Busy : Load<Nothing>
    data class Ready<T>(val value: T) : Load<T>
    data class Failed(val trouble: Trouble) : Load<Nothing>
}

val Trouble.reason: String
    get() = when (this) {
        is Trouble.Unreachable -> reason
        is Trouble.Changed -> reason
        is Trouble.Key -> reason
        is Trouble.Password -> reason
        is Trouble.Missing -> reason
        is Trouble.Other -> reason
    }

/** Holds the screens and talks to the Rust core, one call at a time, off the main thread. */
class RemoteModel(app: Application) : AndroidViewModel(app) {
    @OptIn(ExperimentalCoroutinesApi::class)
    private val core = Dispatchers.IO.limitedParallelism(1)
    private var remote: Remote? = null

    val stack = mutableStateListOf<Screen>(Screen.Home)
    val notices = MutableSharedFlow<String>(extraBufferCapacity = 4)
    var listing by mutableStateOf<Listing?>(null)
        private set
    var draft by mutableStateOf(Draft())
    var formError by mutableStateOf<String?>(null)
        private set
    var working by mutableStateOf(false)
        private set
    var machine by mutableStateOf<Load<MachineView>>(Load.Busy)
        private set
    var log by mutableStateOf<Load<ServiceLog>>(Load.Busy)
        private set

    init {
        viewModelScope.launch { ask { it.machines() }.onSuccess { listing = it }.onFailure(::tell) }
    }

    private suspend fun <T> ask(request: (Remote) -> T): Result<T> = withContext(core) {
        try {
            val opened = remote ?: Remote.open(File(getApplication<Application>().filesDir, "remote").path).also { remote = it }
            Result.success(request(opened))
        } catch (trouble: Trouble) {
            Result.failure(trouble)
        } catch (other: Exception) {
            Result.failure(Trouble.Other(other.message ?: "Something went wrong"))
        }
    }

    private fun tell(error: Throwable) {
        notices.tryEmit((error as? Trouble)?.reason ?: "Something went wrong")
    }

    fun open(screen: Screen) {
        stack.add(screen)
        when (screen) {
            is Screen.Add -> { draft = Draft(); formError = null }
            is Screen.Machine -> load(screen.index)
            is Screen.Logs -> readLogs(screen)
            else -> Unit
        }
    }

    fun back(): Boolean {
        if (stack.size <= 1) return false
        stack.removeAt(stack.lastIndex)
        return true
    }

    /** Whether this saved machine is the sample one inside the app. Its screens say so. */
    fun demo(index: Int) = listing?.machines?.getOrNull(index)?.demo == true

    /**
     * Enter the sample machine the core carries, then check and save it as any other.
     * The core answers for it from sample data and connects to nothing.
     */
    fun tryDemo() {
        if (working) return
        viewModelScope.launch {
            ask { demoMachine() }
                .onSuccess {
                    draft = Draft(it.name, it.address, it.port.toString(), it.user)
                    probe()
                }
                .onFailure(::tell)
        }
    }

    /** Ask the machine for its host key, so its owner can compare it before saving. */
    fun probe() {
        val entered = draft
        val port = entered.port.toIntOrNull()?.takeIf { it in 1..65535 }
        if (port == null) {
            formError = "Enter a port from 1 to 65535"
            return
        }
        working = true
        formError = null
        viewModelScope.launch {
            ask { it.probe(entered.address.trim(), port.toUShort()) }
                .onSuccess { seen -> if (stack.lastOrNull() == Screen.Add) stack[stack.lastIndex] = Screen.Verify(entered, seen) }
                .onFailure { formError = (it as Trouble).reason }
            working = false
        }
    }

    fun save(at: Screen.Verify) {
        working = true
        viewModelScope.launch {
            val d = at.draft
            ask { it.add(d.name, d.address.trim(), d.port.toInt().toUShort(), d.user.trim(), at.seen.key) }
                .onSuccess {
                    listing = it
                    stack.clear()
                    stack.add(Screen.Home)
                    open(Screen.Machine(0))
                }
                .onFailure(::tell)
            working = false
        }
    }

    private var loads = 0
    private var reads = 0

    fun load(index: Int) {
        val list = listing ?: return
        val mine = ++loads
        machine = Load.Busy
        viewModelScope.launch {
            val result: Load<MachineView> = ask { it.view(index.toUInt(), list.revision) }
                .fold({ Load.Ready(it) }, { Load.Failed(it as Trouble) })
            // A slow answer from the machine opened before this one must not fill its screen.
            if (mine == loads) machine = result
        }
    }

    /** Start, stop or restart. The core refuses if the service changed since this view. */
    fun act(index: Int, service: Service, action: String, done: String) {
        val view = (machine as? Load.Ready)?.value ?: return
        working = true
        viewModelScope.launch {
            ask { it.service(index.toUInt(), view.revision, service.project, service.name, action) }
                .onSuccess { notices.tryEmit("$done ${service.name}") }
                .onFailure(::tell)
            working = false
            load(index)
        }
    }

    fun readLogs(at: Screen.Logs) {
        val view = (machine as? Load.Ready)?.value ?: return
        val mine = ++reads
        log = Load.Busy
        viewModelScope.launch {
            val result: Load<ServiceLog> = ask { it.logs(at.index.toUInt(), view.revision, at.service.project, at.service.name) }
                .fold({ Load.Ready(it) }, { Load.Failed(it as Trouble) })
            if (mine == reads) log = result
        }
    }

    /** Sign in once with the account password so the machine accepts this phone's key. */
    fun authorize(index: Int, password: String) {
        val list = listing ?: return
        working = true
        viewModelScope.launch {
            ask { it.authorize(index.toUInt(), list.revision, password) }
                .onSuccess {
                    notices.tryEmit("This phone is trusted")
                    load(index)
                }
                .onFailure(::tell)
            working = false
        }
    }

    fun forget(index: Int) {
        val list = listing ?: return
        viewModelScope.launch {
            ask { it.forget(index.toUInt(), list.revision) }
                .onSuccess {
                    listing = it
                    notices.tryEmit("Machine forgotten")
                    stack.clear()
                    stack.add(Screen.Home)
                }
                .onFailure(::tell)
        }
    }
}
