#include <hyprland/src/plugins/PluginAPI.hpp>
#include <hyprland/src/managers/screenshare/ScreenshareManager.hpp>
#include <hyprland/src/render/Renderer.hpp>
#include <hyprland/src/render/Context.hpp>
#include <hyprland/src/render/pass/RectPassElement.hpp>
#include <hyprland/src/output/Monitor.hpp>
#include <hyprland/src/desktop/state/WindowState.hpp>
#include <hyprland/src/desktop/state/LayerState.hpp>
#include <hyprland/src/desktop/state/FadingOutState.hpp>
#include <hyprland/src/desktop/view/window/Window.hpp>
#include <hyprland/src/desktop/view/window/WindowMetadata.hpp>
#include <hyprland/src/desktop/view/window/WindowPresentation.hpp>
#include <hyprland/src/desktop/view/LayerSurface.hpp>
#include <hyprland/src/desktop/view/Popup.hpp>
#include <hyprland/src/desktop/view/WLSurface.hpp>
#include <hyprland/src/protocols/core/Compositor.hpp>
#include <hyprland/src/managers/fullscreen/FullscreenController.hpp>
#include <hyprland/src/pointer/PointerManager.hpp>
#include <hyprland/src/workspace/HLWorkspace.hpp>
#include <hyprland/src/managers/SessionLockManager.hpp>
#include <hyprland/src/desktop/state/FocusState.hpp>

#include <algorithm>
#include <new>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>

using namespace Screenshare;

namespace {
    constexpr std::string_view APP_ID_MARKER = "io.github.sidepanel";
    constexpr const char*      PLUGIN_NAME   = "sidepanel-stealth";

    template <typename Tag, typename Tag::type Member>
    struct SAccess {
        friend typename Tag::type access(Tag) {
            return Member;
        }
    };

    struct SFrameSession {
        using type = WP<CScreenshareSession> CScreenshareFrame::*;
        friend type access(SFrameSession);
    };
    struct SFrameOverlayCursor {
        using type = bool CScreenshareFrame::*;
        friend type access(SFrameOverlayCursor);
    };
    struct SSessionType {
        using type = eScreenshareType CScreenshareSession::*;
        friend type access(SSessionType);
    };
    struct SSessionCaptureBox {
        using type = CBox CScreenshareSession::*;
        friend type access(SSessionCaptureBox);
    };

    struct SWindowHidden {
        using type = bool Desktop::View::CWindow::*;
        friend type access(SWindowHidden);
    };

    struct SRenderWorkspace {
        using type = void (Render::IHyprRenderer::*)(Render::CRenderContext&, PHLMONITOR, PHLWORKSPACE, const Time::steady_tp&, const CBox&);
        friend type access(SRenderWorkspace);
    };
    struct SRenderIME {
        using type = void (Render::IHyprRenderer::*)(Render::CRenderContext&, PHLMONITOR, const Time::steady_tp&, const CBox&);
        friend type access(SRenderIME);
    };

    template struct SAccess<SFrameSession, &CScreenshareFrame::m_session>;
    template struct SAccess<SFrameOverlayCursor, &CScreenshareFrame::m_overlayCursor>;
    template struct SAccess<SSessionType, &CScreenshareSession::m_type>;
    template struct SAccess<SSessionCaptureBox, &CScreenshareSession::m_captureBox>;
    template struct SAccess<SWindowHidden, &Desktop::View::CWindow::m_hidden>;
    template struct SAccess<SRenderWorkspace, &Render::IHyprRenderer::renderWorkspace>;
    template struct SAccess<SRenderIME, &Render::IHyprRenderer::renderIME>;

    using FRenderFrame = void (*)(CScreenshareFrame*, Render::CRenderContext&);

    HANDLE         g_handle              = nullptr;
    CFunctionHook* g_renderMonitorHook   = nullptr;
    CFunctionHook* g_renderWorkspaceHook = nullptr;

    bool           hasNoScreenShare(const PHLWINDOW& w) {
        return w && w->m_ruleApplicator && w->m_ruleApplicator->noScreenShare().valueOrDefault();
    }

    bool isStealthWindow(const PHLWINDOW& w) {
        return w && w->metadata().appID().find(APP_ID_MARKER) != std::string::npos;
    }

    class CHideStealthWindows {
      public:
        CHideStealthWindows() {
            const auto& WINDOWS = Desktop::windowState();
            if (!WINDOWS)
                return;

            try {
                m_hidden.reserve(WINDOWS->windows().size());
            } catch (const std::bad_alloc&) {
                m_ok = false;
                return;
            }

            for (const auto& w : WINDOWS->windows()) {
                if (!isStealthWindow(w) || w->isHidden())
                    continue;

                m_hidden.push_back(w.get());
                w.get()->*access(SWindowHidden{}) = true;
            }
        }

        ~CHideStealthWindows() {
            for (auto* const w : m_hidden)
                w->*access(SWindowHidden{}) = false;
        }

        bool ok() const {
            return m_ok;
        }

        CHideStealthWindows(const CHideStealthWindows&)            = delete;
        CHideStealthWindows& operator=(const CHideStealthWindows&) = delete;

      private:
        std::vector<Desktop::View::CWindow*> m_hidden;
        bool                                 m_ok = true;
    };

    bool liveBlurOutsideWindowsOn(const PHLMONITOR& monitor) {
        if (monitor->m_specialBlur && monitor->m_specialBlur->value() != 0.F)
            return true;

        if (const auto& LAYERS = Desktop::layerState(); LAYERS) {
            for (const auto& l : LAYERS->layers()) {
                if (l && l->m_ruleApplicator && l->m_ruleApplicator->blurPopups().valueOrDefault() && l->mapped() && l->m_monitor.lock() == monitor)
                    return true;
            }
        }

        const auto& FADING = Desktop::fadingOutState();
        if (!FADING)
            return false;

        return std::ranges::any_of(FADING->fadeouts(), [&monitor](const SP<Desktop::IFadeout>& f) { return f && f->monitor().lock() == monitor && f->effects().preBlur.has_value(); });
    }

    bool imeBelongsToStealthWindow() {
        const auto FOCUS = Desktop::focusState();
        return FOCUS && isStealthWindow(FOCUS->window());
    }

    bool stealthContentOn(const PHLMONITOR& monitor) {
        const auto& WINDOWS = Desktop::windowState();
        if (!WINDOWS)
            return false;

        for (const auto& w : WINDOWS->windows()) {
            if (!isStealthWindow(w) || w->isHidden())
                continue;

            if (g_pHyprRenderer->shouldRenderWindow(w, monitor))
                return true;
        }

        const auto& FADING = Desktop::fadingOutState();
        if (!FADING)
            return false;

        return std::ranges::any_of(FADING->fadeouts(), [&monitor](const SP<Desktop::IFadeout>& f) {
            if (!f)
                return false;
            const auto SOURCE = f->source();
            return SOURCE.noScreenShare && SOURCE.type != Desktop::eFadeoutSource::LAYER && f->monitor().lock() == monitor;
        });
    }

    void drawBlackBox(Render::CRenderContext& ctx, const CBox& box, int round = 0, float roundingPower = 2.F) {
        if (box.w <= 0 || box.h <= 0)
            return;

        CRectPassElement::SRectData data;
        data.box           = box;
        data.color         = Colors::BLACK;
        data.round         = round;
        data.roundingPower = roundingPower;
        auto& pass = ctx.m_currentPass ? *ctx.m_currentPass : ctx.m_pass;
        pass.add(makeUnique<CRectPassElement>(data));
    }

    void coverPopups(Render::CRenderContext& ctx, const SP<Desktop::View::CPopup>& head, const Vector2D& baseOffset, const PHLMONITOR& monitor, const Vector2D& capturePos) {
        if (!head)
            return;

        head->breadthfirst(
            [&](WP<Desktop::View::CPopup> popup, void*) {
                if (!popup || !popup->wlSurface() || !popup->wlSurface()->resource() || !popup->mapped() || !popup->acceptsInput() || !popup->alphaNonZero())
                    return;

                const auto REL = popup->coordsRelativeToParent();
                popup->wlSurface()->resource()->breadthfirst(
                    [&](SP<CWLSurfaceResource> surf, const Vector2D& localOff, void*) {
                        if (!surf)
                            return;
                        const auto BOX = CBox{baseOffset + REL + localOff, surf->m_current.size}.translate(-monitor->m_position).scale(monitor->m_scale).translate(-capturePos);
                        drawBlackBox(ctx, BOX);
                    },
                    nullptr);
            },
            nullptr);
    }

    void coverOtherNoScreenShare(Render::CRenderContext& ctx, const PHLMONITOR& monitor, const Vector2D& capturePos) {
        if (const auto& LAYERS = Desktop::layerState(); LAYERS) {
            for (const auto& l : LAYERS->layers()) {
                if (!l || !l->m_ruleApplicator || !l->m_ruleApplicator->noScreenShare().valueOrDefault())
                    continue;

                if (!l->mapped() || !l->acceptsInput() || !l->alphaNonZero())
                    continue;

                const auto POS  = l->position(Desktop::View::IGeometric::GEOMETRIC_CURRENT);
                const auto SIZE = l->size(Desktop::View::IGeometric::GEOMETRIC_CURRENT);
                drawBlackBox(ctx, CBox{POS.x, POS.y, std::max(SIZE.x, 5.0), std::max(SIZE.y, 5.0)}.translate(-monitor->m_position).scale(monitor->m_scale).translate(-capturePos));

                coverPopups(ctx, l->popupHead(), POS - l->m_geometry.pos(), monitor, capturePos);
            }
        }

        const auto& WINDOWS = Desktop::windowState();
        if (!WINDOWS)
            return;

        for (const auto& w : WINDOWS->windows()) {
            if (!hasNoScreenShare(w) || isStealthWindow(w))
                continue;

            if (!g_pHyprRenderer->shouldRenderWindow(w, monitor) || w->isHidden())
                continue;

            const auto WORKSPACE = w->m_workspace;
            if (!WORKSPACE &&
                w->presentation().alphaValue(Desktop::View::WINDOW_ALPHA_FADE) * w->presentation().alphaValue(Desktop::View::WINDOW_ALPHA_FULLSCREEN) != 0.F)
                continue;

            const auto OFFSET = WORKSPACE && !(w->m_state & Desktop::View::WINDOW_STATE_PINNED) ? WORKSPACE->m_renderOffset->value() : Vector2D{};
            const auto SIZE   = w->size(Desktop::View::IGeometric::GEOMETRIC_CURRENT);
            const auto POS    = w->position(Desktop::View::IGeometric::GEOMETRIC_CURRENT) + OFFSET;
            const auto BOX = CBox{POS.x, POS.y, std::max(SIZE.x, 5.0), std::max(SIZE.y, 5.0)}.translate(-monitor->m_position).scale(monitor->m_scale).translate(-capturePos);

            const bool DONT_ROUND = capturePos != Vector2D{} || (Fullscreen::controller() && Fullscreen::controller()->isFullscreen(w, Fullscreen::FSMODE_FULLSCREEN));
            const int  ROUND      = DONT_ROUND ? 0 : sc<int>(w->presentation().rounding() * monitor->m_scale);
            const auto POWER      = DONT_ROUND ? 2.F : w->presentation().roundingPower();
            drawBlackBox(ctx, BOX, ROUND, POWER);

            if (w->backend().isX11() || !w->popupHead())
                continue;

            coverPopups(ctx, w->popupHead(), POS - w->backend().geometry().box.pos(), monitor, capturePos);
        }
    }

    bool renderWithoutStealthWindows(CScreenshareFrame* frame, Render::CRenderContext& ctx) {
        if (!frame || !g_pHyprRenderer || frame->done())
            return false;

        const auto& SESSION_REF = frame->*access(SFrameSession{});
        if (SESSION_REF.expired())
            return false;

        CScreenshareSession* const SESSION = SESSION_REF.get();
        if (!SESSION)
            return false;

        const auto TYPE = SESSION->*access(SSessionType{});
        if (TYPE != SHARE_MONITOR && TYPE != SHARE_REGION)
            return false;

        const auto MONITOR = SESSION->monitor();
        if (!MONITOR || MONITOR->isMirror() || ctx.m_data.pMonitor.lock() != MONITOR)
            return false;

        if (g_pSessionLockManager && g_pSessionLockManager->isSessionLocked())
            return false;

        if (!stealthContentOn(MONITOR))
            return false;

        const Vector2D BUFFER_SIZE = frame->bufferSize();
        if (BUFFER_SIZE.x <= 0 || BUFFER_SIZE.y <= 0)
            return false;

        const bool NO_BLUR_SOURCE = !ctx.m_data.currentFB || !ctx.m_data.currentFB->getTexture();
        if (NO_BLUR_SOURCE && liveBlurOutsideWindowsOn(MONITOR))
            return false;

        const CHideStealthWindows HIDDEN;
        if (!HIDDEN.ok())
            return false;

        const Vector2D CAPTURE_POS = (SESSION->*access(SSessionCaptureBox{})).pos();

        ctx.m_data.fbSize = BUFFER_SIZE;
        g_pHyprRenderer->setProjectionType(ctx, Render::RPT_EXPORT);
        ctx.m_data.transformDamage = false;
        ctx.m_data.noSimplify      = true;
        ctx.m_data.damage.add(CBox{{}, MONITOR->m_transformedSize}).add(CBox{{}, BUFFER_SIZE + CAPTURE_POS});
        g_pHyprRenderer->setViewport(0, 0, BUFFER_SIZE.x, BUFFER_SIZE.y);
        g_pHyprRenderer->startRenderPass(ctx);

        const bool OLD_BLUR        = MONITOR->m_blurFBDirty;
        ctx.m_renderingCapture     = true;
        ctx.m_blockSurfaceFeedback = true;
        ctx.m_renderingSnapshot    = ctx.m_renderingSnapshot || NO_BLUR_SOURCE;
        MONITOR->m_blurFBDirty     = false;

        const auto NOW      = Time::steadyNow();
        const CBox GEOMETRY = {-CAPTURE_POS.x, -CAPTURE_POS.y, MONITOR->m_transformedSize.x, MONITOR->m_transformedSize.y};
        auto&      renderer = *g_pHyprRenderer;
        (renderer.*access(SRenderWorkspace{}))(ctx, MONITOR, MONITOR->m_activeWorkspace, NOW, GEOMETRY);
        if (!imeBelongsToStealthWindow())
            (renderer.*access(SRenderIME{}))(ctx, MONITOR, NOW, GEOMETRY);

        MONITOR->m_blurFBDirty = OLD_BLUR || MONITOR->m_blurFBDirty;

        coverOtherNoScreenShare(ctx, MONITOR, CAPTURE_POS);

        if (frame->*access(SFrameOverlayCursor{}) && Pointer::mgr()) {
            CRegion  fakeDamage = {0, 0, BUFFER_SIZE.x, BUFFER_SIZE.y};
            Vector2D cursorPos  = Pointer::mgr()->untransformedPosition() - MONITOR->m_position - CAPTURE_POS / MONITOR->m_scale;
            Pointer::mgr()->renderSoftwareCursorsFor(ctx, MONITOR, NOW, fakeDamage, cursorPos, true);
        }

        return true;
    }

    void hkRenderMonitor(CScreenshareFrame* frame, Render::CRenderContext& ctx) {
        if (renderWithoutStealthWindows(frame, ctx))
            return;

        if (g_renderMonitorHook && g_renderMonitorHook->m_original)
            rc<FRenderFrame>(g_renderMonitorHook->m_original)(frame, ctx);
    }

    void hkRenderWorkspace(CScreenshareFrame* frame, Render::CRenderContext& ctx) {
        if (!g_renderWorkspaceHook || !g_renderWorkspaceHook->m_original)
            return;

        const CHideStealthWindows HIDDEN;
        if (!HIDDEN.ok())
            return;

        rc<FRenderFrame>(g_renderWorkspaceHook->m_original)(frame, ctx);
    }

    [[noreturn]] void fail(const std::string& reason) {
        HyprlandAPI::addNotification(g_handle, std::string{"["} + PLUGIN_NAME + "] " + reason, CHyprColor{1.0, 0.2, 0.2, 1.0}, 8000);
        throw std::runtime_error(std::string{"["} + PLUGIN_NAME + "] " + reason);
    }

    void* findFrameFunction(const std::string& name) {
        const std::string DEMANGLED = "Screenshare::CScreenshareFrame::" + name + "(Render::CRenderContext&)";
        void*             target    = nullptr;
        for (const auto& fn : HyprlandAPI::findFunctionsByName(g_handle, name)) {
            if (fn.demangled != DEMANGLED)
                continue;
            if (target)
                fail("ambiguous screenshare function " + name);
            target = fn.address;
        }

        if (!target)
            fail("screenshare function " + name + " not found");
        return target;
    }

    void removeHooks() {
        for (auto** hook : {&g_renderWorkspaceHook, &g_renderMonitorHook}) {
            if (!*hook)
                continue;
            (*hook)->unhook();
            HyprlandAPI::removeFunctionHook(g_handle, *hook);
            *hook = nullptr;
        }
    }

    CFunctionHook* installHook(void* target, void* destination) {
        auto* const HOOK = HyprlandAPI::createFunctionHook(g_handle, target, destination);
        if (!HOOK) {
            removeHooks();
            fail("could not create a screenshare hook");
        }

        if (!HOOK->hook()) {
            HyprlandAPI::removeFunctionHook(g_handle, HOOK);
            removeHooks();
            fail("could not install a screenshare hook");
        }
        return HOOK;
    }
}

APICALL EXPORT std::string PLUGIN_API_VERSION() {
    return HYPRLAND_API_VERSION;
}

APICALL EXPORT PLUGIN_DESCRIPTION_INFO PLUGIN_INIT(HANDLE handle) {
    g_handle = handle;

    const std::string HASH        = __hyprland_api_get_hash();
    const std::string CLIENT_HASH = __hyprland_api_get_client_hash();
    if (HASH != CLIENT_HASH)
        fail("built for a different Hyprland (" + CLIENT_HASH + "), running " + HASH + "; rebuild the plugin");

    void* const MONITOR_TARGET   = findFrameFunction("renderMonitor");
    void* const WORKSPACE_TARGET = findFrameFunction("renderWorkspace");

    g_renderMonitorHook   = installHook(MONITOR_TARGET, rc<void*>(&hkRenderMonitor));
    g_renderWorkspaceHook = installHook(WORKSPACE_TARGET, rc<void*>(&hkRenderWorkspace));

    return {PLUGIN_NAME, "Leaves io.github.sidepanel windows out of monitor, region and workspace captures", "sidepanel maintainers", "0.1.0"};
}

APICALL EXPORT void PLUGIN_EXIT() {
    removeHooks();
    g_handle = nullptr;
}
