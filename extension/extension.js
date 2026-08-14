import Gio from 'gi://Gio';
import Meta from 'gi://Meta';
import Cogl from 'gi://Cogl';
import Clutter from 'gi://Clutter';
import Gst from 'gi://Gst';
import GLib from 'gi://GLib';
import GDesktopEnums from 'gi://GDesktopEnums';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const SCHEMA = 'io.github.gnomewallpapers';
const ACTIVE_KEY = 'active-wallpapers';
const VIDEO_KEY = 'monitor-videos';
const FIT_KEY = 'fit';

const FRAME_INTERVAL_MS = 50; // ~20 fps is plenty for a wallpaper

const MAX_UPLOAD_FAILURES = 60;
const MAX_PIPELINE_ERRORS = 5;

let _settings = null;
let _entries = {}; // monitorIndex -> entry
let _signals = [];
let _gstInitialized = false;
let _gstOk = false; // only meaningful once _gstInitialized is true
let _idleId = 0; // pending initial-render idle source

// GStreamer is only initialized once a video is actually configured, so that a
// GStreamer problem can never affect a static-only setup.
function _ensureGst() {
    if (_gstInitialized)
        return _gstOk;
    try {
        GLib.setenv('GST_DEBUG', 'GST_PIPELINE:3,decodebin:3', true);
        Gst.init(null);
        _gstOk = true;
    } catch (e) {
        logError(e, 'gnome-wallpapers: GStreamer init failed');
        _gstOk = false;
    }
    // Only attempt initialization once per session: a broken GStreamer must
    // not be poked again from every pipeline start.
    _gstInitialized = true;
    return _gstOk;
}

function _connectorMap() {
    try {
        // Meta.Monitor does not expose its index or geometry in this mutter version,
        // but monitorManager.get_monitors() is ordered by monitor index, so the array
        // position maps 1:1 to the index used by Main.layoutManager.monitors.
        const monitorManager = global.backend.get_monitor_manager();
        const monitors = monitorManager.get_monitors();
        const map = {};
        for (let i = 0; i < monitors.length; i++) {
            map[i] = monitors[i].get_connector();
        }
        return map;
    } catch (e) {
        logError(e, 'gnome-wallpapers: failed to read monitor connectors');
        return {};
    }
}

function _styleFromFit(fit) {
    switch (fit) {
    case 'center':
        return GDesktopEnums.BackgroundStyle.CENTERED;
    case 'scaled':
        return GDesktopEnums.BackgroundStyle.SCALED;
    case 'stretch':
    case 'fill':
        return GDesktopEnums.BackgroundStyle.STRETCHED;
    case 'zoom':
    default:
        return GDesktopEnums.BackgroundStyle.ZOOM;
    }
}

function _coglContext() {
    const stage = global.stage;
    if (!stage || !stage.context)
        return null;
    try {
        const clutterContext = stage.context;
        const backend = clutterContext.get_backend();
        return backend.get_cogl_context();
    } catch (e) {
        logError(e, 'gnome-wallpapers: failed to obtain Cogl context');
        return null;
    }
}

function _raise(actor) {
    // Purely cosmetic stacking: if this fails the wallpaper still renders,
    // just possibly underneath another layer. Never let it propagate.
    try {
        Main.layoutManager._backgroundGroup.set_child_above_sibling(actor, null);
    } catch (e) {
        logError(e, 'gnome-wallpapers: failed to raise background actor');
    }
}

function _createActor(monitor) {
    const actor = new Clutter.Actor();
    try {
        actor.set_position(monitor.x, monitor.y);
        actor.set_size(monitor.width, monitor.height);
        Main.layoutManager._backgroundGroup.add_child(actor);
        _raise(actor);
    } catch (e) {
        // Make sure a half-parented actor is never left behind in the group.
        try {
            if (actor.get_parent())
                Main.layoutManager._backgroundGroup.remove_child(actor);
            actor.destroy();
        } catch (e2) {
            logError(e2, 'gnome-wallpapers: failed to clean up half-created actor');
        }
        throw e;
    }
    return actor;
}

class StaticEntry {
    constructor(monitor, uri, fit) {
        this.kind = 'static';
        this.monitorIndex = monitor.index;
        this.background = null;
        this.actor = null;
        try {
            this.background = new Meta.Background({meta_display: global.display});
            this.actor = new Meta.BackgroundActor({
                meta_display: global.display,
                monitor: monitor.index,
            });
            this.actor.set_position(monitor.x, monitor.y);
            this.actor.set_size(monitor.width, monitor.height);
            this.actor.content.set_background(this.background);
            Main.layoutManager._backgroundGroup.add_child(this.actor);
            _raise(this.actor);
            this.background.set_file(Gio.File.new_for_uri(uri), fit);
        } catch (e) {
            // Never leave a half-configured actor in the background group.
            logError(e, 'gnome-wallpapers: failed to create static background entry');
            this.destroy();
            throw e;
        }
    }

    destroy() {
        // Idempotent: safe to call any number of times, in any state.
        try {
            if (this.actor) {
                this.actor.destroy();
                this.actor = null;
            }
        } catch (e) {
            logError(e, 'gnome-wallpapers: failed to destroy static entry');
            this.actor = null;
        }
        this.background = null;
    }
}

class VideoEntry {
    constructor(monitor, path, fit) {
        this.kind = 'video';
        this.monitorIndex = monitor.index;
        this.path = path;
        this.fit = fit;
        this.texture = null;
        this.textureContent = null;
        this.actor = null;
        this.pipeline = null;
        this.sink = null;
        this.bus = null;
        this._busId = 0;
        this._timerId = 0;
        this._badFrameCount = 0;
        this._uploadFailures = 0;
        this._pipelineErrors = 0;
        this._destroyed = false;
        try {
            this.actor = _createActor(monitor);
            if (!this._startPipeline(path, monitor.width, monitor.height))
                throw new Error('video pipeline failed to start');
        } catch (e) {
            logError(e, 'gnome-wallpapers: failed to create video background entry');
            this.destroy();
            throw e;
        }
    }

    _startPipeline(path, maxWidth, maxHeight) {
        if (!_ensureGst())
            return false;
        try {
            // Caps are constrained programmatically for two reasons:
            //  1. parse_launch's grammar rejects `<=` inside caps strings.
            //  2. On GStreamer >= 1.28, Gst.Caps.from_string also rejects the
            //     `width<=N` shorthand (it returns null). Setting `sink.caps`
            //     to null silently leaves the pipeline unconstrained, which
            //     lets decodebin pick a hardware decoder whose NV12
            //     CUDA-memory frames pass straight through videoconvert and
            //     end up being uploaded as RGBA -> corrupted video output.
            // The explicit `(int)[1,N]` range syntax parses on all versions,
            // and `memory:SystemMemory` guarantees CPU-mappable frames.
            const caps = Gst.Caps.from_string(
                'video/x-raw(memory:SystemMemory),format=RGBA,' +
                `width=(int)[1,${maxWidth}],height=(int)[1,${maxHeight}]`);
            if (!caps)
                throw new Error('failed to build RGBA caps');
            const pipeline = Gst.parse_launch(
                'filesrc name=src ! decodebin ! videoconvert ! videoscale ! ' +
                'capsfilter name=capfilter ! appsink name=sink ' +
                'sync=true drop=true max-buffers=2');
            if (!pipeline)
                throw new Error('parse_launch returned null pipeline');
            const capfilter = pipeline.get_by_name('capfilter');
            const sink = pipeline.get_by_name('sink');
            const src = pipeline.get_by_name('src');
            if (!capfilter || !sink || !src)
                throw new Error('pipeline is missing required elements');
            capfilter.set_property('caps', caps);
            sink.caps = caps;
            src.set_property('location', path);
            this.pipeline = pipeline;
            this.sink = sink;

            const bus = pipeline.get_bus();
            if (!bus)
                throw new Error('pipeline has no bus');
            this.bus = bus;
            bus.add_signal_watch();
            this._busId = bus.connect('message', (b, msg) => this._onBusMessage(b, msg));

            this._timerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, FRAME_INTERVAL_MS, () => {
                this._pullFrame();
                return GLib.SOURCE_CONTINUE;
            });

            pipeline.set_state(Gst.State.PLAYING);
            return true;
        } catch (e) {
            logError(e, 'gnome-wallpapers: failed to start video pipeline');
            this._teardownPipeline();
            return false;
        }
    }

    _onBusMessage(_bus, msg) {
        // Bus handlers fire from the streaming context; they must never
        // throw into the shell either.
        try {
            if (!msg || this._destroyed || !this.pipeline)
                return;
            if (msg.type === Gst.MessageType.EOS) {
                const pipeline = this.pipeline;
                // Defer the loop seek: seeking synchronously inside the
                // bus handler can deadlock the streaming thread.
                GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
                    try {
                        // The pipeline may have been torn down by the time
                        // this idle runs; only seek the exact one we own.
                        if (this._destroyed || this.pipeline !== pipeline)
                            return GLib.SOURCE_REMOVE;
                        pipeline.seek_simple(Gst.Format.TIME,
                            Gst.SeekFlags.FLUSH | Gst.SeekFlags.KEY_UNIT, 0);
                    } catch (e) {
                        logError(e, 'gnome-wallpapers: loop seek failed');
                    }
                    return GLib.SOURCE_REMOVE;
                });
            } else if (msg.type === Gst.MessageType.ERROR) {
                this._pipelineErrors += 1;
                const [err] = msg.parse_error();
                logError(err, 'Video wallpaper pipeline error');
                if (this._pipelineErrors >= MAX_PIPELINE_ERRORS) {
                    log('gnome-wallpapers: too many pipeline errors, giving up on video');
                    this._teardownPipeline();
                }
            }
        } catch (e) {
            logError(e, 'gnome-wallpapers: video bus handler failed');
        }
    }

    _pullFrame() {
        // Runs on a GLib timeout; it must NEVER throw, because an exception
        // escaping a callback is reported to the shell and destroys the
        // source, leaving the entry in a broken half state.
        if (this._destroyed || !this.sink || !this.pipeline)
            return;
        let buffer = null;
        let mapinfo = null;
        try {
            const sample = this.sink.emit('try-pull-sample', 0);
            if (!sample)
                return;
            buffer = sample.get_buffer();
            if (!buffer)
                return;
            const caps = sample.get_caps();
            if (!caps)
                return;
            const structure = caps.get_structure(0);
            if (!structure)
                return;
            let width = 0;
            let height = 0;
            try {
                const [, w] = structure.get_int('width');
                const [, h] = structure.get_int('height');
                width = w;
                height = h;
            } catch (e) {
                // Unreadable dimensions fall through and are rejected below.
            }
            // Note: gst_structure_get_string returns the plain string (no
            // [ok, value] tuple), unlike get_int.
            const format = structure.get_string('format');
            if (!format || format !== 'RGBA' ||
                width <= 0 || height <= 0 ||
                buffer.get_size() < width * height * 4) {
                // Never upload buffers that do not match RGBA size expectations:
                // doing so reads out of bounds and paints garbage on the desktop.
                this._badFrameCount = (this._badFrameCount || 0) + 1;
                if (this._badFrameCount === 1 || this._badFrameCount % 30 === 0)
                    log(`gnome-wallpapers: rejecting unexpected video frame `
                        + `(format=${format}, ${width}x${height}, `
                        + `${buffer.get_size()} bytes)`);
                if (this._badFrameCount >= MAX_UPLOAD_FAILURES) {
                    log('gnome-wallpapers: giving up on video, too many bad frames');
                    this._teardownPipeline();
                }
                return;
            }
            this._badFrameCount = 0;
            const [mapped, map] = buffer.map(Gst.MapFlags.READ);
            mapinfo = map;
            if (!mapped || !mapinfo || !mapinfo.data || mapinfo.data.byteLength <= 0)
                return;
            const ctx = _coglContext();
            if (!ctx) {
                this._uploadFailures = (this._uploadFailures || 0) + 1;
                if (this._uploadFailures === 1 || this._uploadFailures % 30 === 0)
                    log('gnome-wallpapers: no Cogl context available for video frame');
                if (this._uploadFailures >= MAX_UPLOAD_FAILURES) {
                    log('gnome-wallpapers: giving up on video, no Cogl context');
                    this._teardownPipeline();
                }
                return;
            }
            if (!this.texture) {
                let texture = Cogl.Texture2D.new_from_data(
                    ctx, width, height,
                    Cogl.PixelFormat.RGBA_8888, width * 4, mapinfo.data);
                if (!texture) {
                    texture = Cogl.Texture2D.new_with_size(ctx, width, height);
                    texture.set_components(Cogl.TextureComponents.RGBA);
                    texture.set_premultiplied(true);
                    texture.allocate();
                    texture.set_data(
                        Cogl.PixelFormat.RGBA_8888, width * 4, mapinfo.data, 0);
                }
                if (!texture) {
                    log(`gnome-wallpapers: texture creation failed (${width}x${height})`);
                    return;
                }
                this.texture = texture;
                // TextureContent has no settable `texture` property; the
                // content must be created from the texture directly.
                this.textureContent =
                    Clutter.TextureContent.new_from_texture(texture, null);
                this.actor.content = this.textureContent;
                const check = this.textureContent.get_texture() === texture;
                log(`gnome-wallpapers: video playing ${width}x${height} `
                    + `v8 content-texture=${check ? 'ok' : 'MISSING'}`);
            } else {
                // Update the texture in place. Creating a new Cogl texture
                // per frame would accumulate GPU memory until GC runs,
                // which can hang the compositor.
                let updated = false;
                try {
                    this.texture.set_data(
                        Cogl.PixelFormat.RGBA_8888, width * 4, mapinfo.data, 0);
                    updated = true;
                } catch (e) {
                    updated = false;
                }
                if (!updated) {
                    const texture = Cogl.Texture2D.new_from_data(
                        ctx, width, height,
                        Cogl.PixelFormat.RGBA_8888, width * 4, mapinfo.data);
                    if (texture) {
                        this.texture = texture;
                        this.textureContent =
                            Clutter.TextureContent.new_from_texture(texture, null);
                        this.actor.content = this.textureContent;
                    }
                }
            }
            if (this.textureContent)
                this.textureContent.invalidate();
        } catch (e) {
            this._uploadFailures = (this._uploadFailures || 0) + 1;
            if (this._uploadFailures === 1 || this._uploadFailures % 30 === 0)
                logError(e, 'Failed to upload video frame');
            if (this._uploadFailures >= MAX_UPLOAD_FAILURES) {
                log('gnome-wallpapers: giving up on video, too many upload failures');
                this._teardownPipeline();
            }
        } finally {
            // Always unmap; leaking a mapping can corrupt the buffer pool.
            if (buffer && mapinfo) {
                try {
                    buffer.unmap(mapinfo);
                } catch (e) {
                    logError(e, 'gnome-wallpapers: failed to unmap video frame');
                }
            }
        }
    }

    _teardownPipeline() {
        if (this._timerId) {
            try {
                GLib.source_remove(this._timerId);
            } catch (e) {
                logError(e, 'gnome-wallpapers: failed to remove video frame timer');
            }
            this._timerId = 0;
        }
        if (this.bus) {
            try {
                this.bus.remove_signal_watch();
                if (this._busId)
                    this.bus.disconnect(this._busId);
            } catch (e) {
                logError(e, 'gnome-wallpapers: failed to detach pipeline bus');
            }
            this._busId = 0;
            this.bus = null;
        }
        if (this.pipeline) {
            try {
                this.pipeline.set_state(Gst.State.NULL);
            } catch (e) {
                logError(e, 'gnome-wallpapers: failed to stop video pipeline');
            }
            this.pipeline = null;
            this.sink = null;
        }
        this.texture = null;
        this.textureContent = null;
    }

    destroy() {
        // Idempotent: safe to call any number of times, in any state.
        if (this._destroyed)
            return;
        this._destroyed = true;
        this._teardownPipeline();
        if (this.actor) {
            try {
                this.actor.destroy();
            } catch (e) {
                logError(e, 'gnome-wallpapers: failed to destroy video actor');
            }
            this.actor = null;
        }
    }
}

function _asObject(value) {
    // deep_unpack() normally yields null or a plain object, but defensive
    // casting costs nothing and stops a stray non-object from killing the
    // whole update.
    if (value === null || typeof value !== 'object')
        return {};
    return value;
}

function _destroyEntry(entry) {
    if (!entry)
        return;
    try {
        entry.destroy();
    } catch (e) {
        logError(e, 'gnome-wallpapers: failed to destroy background entry');
    }
}

function _update() {
    if (!_settings)
        return;

    // The whole update runs inside one guard: a settings or monitor signal
    // handler must never let an exception escape into the shell.
    try {
        const active = _asObject(_settings.get_value(ACTIVE_KEY).deep_unpack());
        const videos = _asObject(_settings.get_value(VIDEO_KEY).deep_unpack());
        const fit = _styleFromFit(_settings.get_string(FIT_KEY));
        const connectors = _connectorMap();

        // Decide the desired entry for each monitor.
        const desired = {};
        for (const monitor of Main.layoutManager.monitors) {
            const connector = connectors[monitor.index];
            if (!connector)
                continue;
            if (videos[connector])
                desired[monitor.index] = {kind: 'video', path: videos[connector]};
            else if (active[connector])
                desired[monitor.index] = {kind: 'static', uri: active[connector]};
        }

        // Tear down entries that are no longer wanted or changed.
        for (const index in _entries) {
            const entry = _entries[index];
            const want = desired[index];
            const stale =
                !want ||
                (entry.kind === 'video' && want.kind !== 'video') ||
                (entry.kind === 'video' && want.kind === 'video' && entry.path !== want.path) ||
                (entry.kind === 'static' && want.kind !== 'static');
            if (stale) {
                _destroyEntry(entry);
                delete _entries[index];
            }
        }

        // Create missing entries.
        for (const index in desired) {
            const want = desired[index];
            const entry = _entries[index];
            if (entry && entry.kind === want.kind &&
                (want.kind !== 'video' || entry.path === want.path))
                continue;

            const monitor = Main.layoutManager.monitors[index];
            if (!monitor)
                continue;
            try {
                if (want.kind === 'video')
                    _entries[index] = new VideoEntry(monitor, want.path, fit);
                else
                    _entries[index] = new StaticEntry(monitor, want.uri, fit);
            } catch (e) {
                logError(e, 'gnome-wallpapers: failed to create background entry');
            }
        }
    } catch (e) {
        logError(e, 'gnome-wallpapers: update failed');
    }
}

export default class PerMonitorWallpaperExtension {
    enable() {
        try {
            _settings = new Gio.Settings({schema_id: SCHEMA});
        } catch (e) {
            // Never let enable() throw: the shell reports that as an
            // extension error state and may disable extensions wholesale.
            logError(e, 'gnome-wallpapers: could not open settings schema, '
                + 'staying inactive');
            _settings = null;
            return;
        }
        try {
            _signals.push(
                {
                    obj: _settings,
                    id: _settings.connect(`changed::${ACTIVE_KEY}`, () => _update()),
                },
                {
                    obj: _settings,
                    id: _settings.connect(`changed::${VIDEO_KEY}`, () => _update()),
                },
                {
                    obj: _settings,
                    id: _settings.connect(`changed::${FIT_KEY}`, () => _update()),
                },
                {
                    obj: Main.layoutManager,
                    id: Main.layoutManager.connect('monitors-changed', () => _update()),
                },
            );
            // Defer the initial render until the shell has finished starting up,
            // so that a problem in the rendering path can never block login.
            _idleId = GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
                _idleId = 0;
                _update();
                return GLib.SOURCE_REMOVE;
            });
        } catch (e) {
            logError(e, 'gnome-wallpapers: enable failed, rolling back');
            try {
                this.disable();
            } catch (e2) {
                logError(e2, 'gnome-wallpapers: rollback after failed enable failed');
            }
        }
    }

    disable() {
        // disable() must be safe to call at any time, in any state, and must
        // never throw: it is the last line of defense before the shell
        // considers the extension broken.
        for (const sig of _signals) {
            try {
                sig.obj.disconnect(sig.id);
            } catch (e) {
                logError(e, 'gnome-wallpapers: failed to disconnect signal');
            }
        }
        _signals = [];

        for (const index in _entries) {
            _destroyEntry(_entries[index]);
            delete _entries[index];
        }
        _entries = {};

        if (_idleId) {
            try {
                GLib.source_remove(_idleId);
            } catch (e) {
                logError(e, 'gnome-wallpapers: failed to remove pending idle');
            }
            _idleId = 0;
        }

        if (_settings) {
            try {
                _settings.run_dispose();
            } catch (e) {
                logError(e, 'gnome-wallpapers: failed to dispose settings');
            }
            _settings = null;
        }
    }
}
