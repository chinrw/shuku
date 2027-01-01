package io.github.chinrw.shuku.pico

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.pointerInput
import com.pico.spatial.core.ecs.CollisionComponent
import com.pico.spatial.core.ecs.Entity
import com.pico.spatial.core.ecs.InteractableComponent
import com.pico.spatial.core.ecs.resource.PhysicsMaterialResource
import com.pico.spatial.core.ecs.resource.ShapeResource
import com.pico.spatial.core.math.Vector3
import com.pico.spatial.ui.foundation.content.SpatialView

// The Stage and the book window have distinct Compose roots.
val LocalBackdrop = staticCompositionLocalOf<MutableState<(() -> Unit)?>> { error("Missing Stage") }

@Composable
fun Backdrop(onTap: () -> Unit) {
    val advance by rememberUpdatedState(onTap)
    SpatialView(Modifier.fillMaxSize().pointerInput(Unit) {
        awaitEachGesture {
            val down = awaitFirstDown()
            while (true) {
                val change = awaitPointerEvent().changes.singleOrNull() ?: break
                if (change.isConsumed || change.id != down.id ||
                    change.uptimeMillis - down.uptimeMillis >= HOLD_MS ||
                    (change.position - down.position).getDistance() > viewConfiguration.touchSlop) break
                if (!change.pressed) {
                    advance()
                    break
                }
            }
        }
    }, initial = { content, _ ->
        // Six input-only faces behind the book leave the Full Space background black.
        val faces = buildList {
            for (d in listOf(-6f, 6f)) {
                add(ShapeResource.createBox(Vector3(12f, 12f, 0.01f)).offsetByTranslation(Vector3(0f, 0f, d)))
                add(ShapeResource.createBox(Vector3(12f, 0.01f, 12f)).offsetByTranslation(Vector3(0f, d, 0f)))
                add(ShapeResource.createBox(Vector3(0.01f, 12f, 12f)).offsetByTranslation(Vector3(d, 0f, 0f)))
            }
        }
        content.addEntity(Entity().apply {
            components.set(InteractableComponent())
            components.set(CollisionComponent(faces, PhysicsMaterialResource(0f, 0f, 0f)))
        })
    })
}
