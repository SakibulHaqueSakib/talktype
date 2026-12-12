/* The libibus bridge. Rust owns the dictation session and all edit decisions.
 * All calls and D-Bus callbacks run on the same thread and main context. */
#include <ibus.h>
#include <linux/input-event-codes.h>
#include <stdint.h>

#define ENGINE_NAME "talktype"
#define COMPONENT_NAME "org.freedesktop.IBus.TalkType"

typedef struct {
    uint64_t editor;
    uint64_t revision;
    const char *text;
    uint32_t cursor;
    uint32_t anchor;
    uint32_t secure;
    uint32_t gtk_client;
} TTContext;

typedef enum { TOGGLE = 1, NEXT_LANGUAGE, CMD_DOWN, CMD_UP, CMD_USED, CMD_CANCEL } EventKind;

typedef struct {
    uint64_t editor;
    int64_t age_us;
    uint32_t kind;
} TTEvent;

typedef struct _TalkTypeEngine TalkTypeEngine;

typedef struct {
    GMainContext *loop;
    IBusBus *bus;
    IBusFactory *factory;
    TalkTypeEngine *active;
    GQueue events;
    uint64_t next_editor;
    guint next_object;
    gboolean language_hotkey;
    gboolean owns_name;
} TTIBus;

struct _TalkTypeEngine {
    IBusEngine parent;
    TTIBus *service;
    char *path;
    TTContext context;
    gboolean surrounding_supported;
    gboolean gtk4_client;
    gboolean legacy_focus;
    gboolean command_down;
    gboolean command_used;
    guint shortcut_down;
    gboolean preedit_visible;
};

typedef IBusEngineClass TalkTypeEngineClass;

G_DEFINE_TYPE(TalkTypeEngine, talktype_engine, IBUS_TYPE_ENGINE)

static void push_key(TalkTypeEngine *engine, EventKind kind)
{
    TTEvent *event = g_new(TTEvent, 1);
    *event = (TTEvent) { engine->context.editor, g_get_monotonic_time(), kind };
    g_queue_push_tail(&engine->service->events, event);
}

static void forget_surrounding(TalkTypeEngine *engine)
{
    g_free((char *)engine->context.text);
    engine->context.text = NULL;
    engine->context.revision++;
}

static void preedit(TalkTypeEngine *engine, const char *text)
{
    gboolean visible = *text != '\0';
    if (!visible && !engine->preedit_visible)
        return;
    IBusText *value = ibus_text_new_from_string(text);
    if (visible)
        ibus_text_append_attribute(value, IBUS_ATTR_TYPE_UNDERLINE,
                                  IBUS_ATTR_UNDERLINE_SINGLE, 0, -1);
    ibus_engine_update_preedit_text_with_mode(IBUS_ENGINE(engine), value,
        g_utf8_strlen(text, -1), visible, IBUS_ENGINE_PREEDIT_CLEAR);
    engine->preedit_visible = visible;
}

static void leave(TalkTypeEngine *engine)
{
    if (engine->command_down)
        push_key(engine, CMD_CANCEL);
    engine->command_down = FALSE;
    engine->legacy_focus = FALSE;
    engine->shortcut_down = 0;
    /* The daemon/client clears a preedit with focus mode CLEAR. */
    engine->preedit_visible = FALSE;
    forget_surrounding(engine);
    g_clear_pointer(&engine->path, g_free);
    engine->context.editor = 0;
    if (engine->service->active == engine)
        engine->service->active = NULL;
}

static void focus_in(IBusEngine *base, const char *path, const char *client)
{
    TalkTypeEngine *engine = (TalkTypeEngine *)base;
    TTIBus *service = engine->service;
    if (service->active != NULL)
        leave(service->active);
    if (client == NULL || !*client || g_str_equal(client, "fake"))
        return;
    service->active = engine;
    engine->path = g_strdup(path);
    engine->context.editor = ++service->next_editor;
    engine->gtk4_client = g_str_has_prefix(client, "gtk4-im:");
    engine->context.gtk_client = engine->gtk4_client || g_str_has_prefix(client, "gtk3-im:");
    engine->surrounding_supported = engine->context.gtk_client || g_str_equal(client, "gnome-shell");
    ibus_engine_get_surrounding_text(base, NULL, NULL, NULL);
}

static void focus_out(IBusEngine *base, const char *path)
{
    TalkTypeEngine *engine = (TalkTypeEngine *)base;
    if (engine->legacy_focus || g_strcmp0(engine->path, path) == 0)
        leave(engine);
}

static void legacy_focus_in(IBusEngine *base)
{
    TalkTypeEngine *engine = (TalkTypeEngine *)base;
    /* The daemon can send legacy FocusIn before it has read FocusId.
     * Wait for a field's first key before accepting this anonymous focus. */
    if (engine->service->active != NULL)
        leave(engine->service->active);
    engine->legacy_focus = TRUE;
}

static void legacy_focus_out(IBusEngine *base)
{
    leave((TalkTypeEngine *)base);
}

static void enable(IBusEngine *base)
{
    base->enabled = TRUE;
    ibus_engine_get_surrounding_text(base, NULL, NULL, NULL);
}

static void disable(IBusEngine *base)
{
    base->enabled = FALSE;
    leave((TalkTypeEngine *)base);
}

static void reset(IBusEngine *base)
{
    TalkTypeEngine *engine = (TalkTypeEngine *)base;
    if (engine->service->active == engine) {
        preedit(engine, "");
        /* Reset invalidates ownership, even if the client's next read is
         * identical and the daemon suppresses that surrounding-text update. */
        engine->context.revision++;
    }
}

static void content_type(IBusEngine *base, guint purpose, guint hints)
{
    TalkTypeEngine *engine = (TalkTypeEngine *)base;
    uint32_t secure = purpose == IBUS_INPUT_PURPOSE_PASSWORD ||
                      purpose == IBUS_INPUT_PURPOSE_PIN ||
                      (hints & IBUS_INPUT_HINT_PRIVATE) != 0;
    if (secure != engine->context.secure && engine->service->active == engine) {
        if (engine->command_down)
            push_key(engine, CMD_CANCEL);
        engine->command_down = FALSE;
        preedit(engine, "");
        forget_surrounding(engine);
        engine->context.editor = ++engine->service->next_editor;
    }
    engine->context.secure = secure;
}

static void surrounding(IBusEngine *base, IBusText *value, guint cursor, guint anchor)
{
    TalkTypeEngine *engine = (TalkTypeEngine *)base;
    TTContext *context = &engine->context;
    if (engine->service->active != engine || context->secure || !engine->surrounding_supported)
        return;
    const char *text = ibus_text_get_text(value);
    if (cursor == context->cursor && anchor == context->anchor &&
        g_strcmp0(text, context->text) == 0)
        return;
    if (engine->command_down)
        engine->command_used = TRUE;
    forget_surrounding(engine);
    context->text = g_strdup(text);
    context->cursor = cursor;
    context->anchor = anchor;
}

static gboolean process_key(IBusEngine *base, guint key, guint code, guint state)
{
    (void)code;
    TalkTypeEngine *engine = (TalkTypeEngine *)base;
    if (!base->enabled || (state & IBUS_FORWARD_MASK))
        return FALSE;
    if (engine->legacy_focus && engine->service->active == NULL &&
        (base->client_capabilities & IBUS_CAP_PREEDIT_TEXT)) {
        engine->service->active = engine;
        engine->context.editor = ++engine->service->next_editor;
        engine->surrounding_supported = FALSE;
        engine->context.gtk_client = FALSE;
        engine->gtk4_client = FALSE;
    }
    if (engine->service->active != engine)
        return FALSE;
    gboolean release = (state & IBUS_RELEASE_MASK) != 0;
    if (key == IBUS_KEY_Control_R) {
        if (!release && !engine->command_down && !engine->context.secure) {
            engine->command_down = TRUE;
            engine->command_used = (state & (IBUS_SHIFT_MASK | IBUS_MOD1_MASK |
                IBUS_CONTROL_MASK | IBUS_SUPER_MASK | IBUS_MOD4_MASK)) != 0;
            push_key(engine, CMD_DOWN);
        } else if (release && engine->command_down) {
            engine->command_down = FALSE;
            push_key(engine, engine->command_used ? CMD_USED : CMD_UP);
        }
        return FALSE;
    }
    if (!release && engine->command_down)
        engine->command_used = TRUE;

    if (key == IBUS_KEY_L)
        key = IBUS_KEY_l;
    if (release && key == engine->shortcut_down) {
        engine->shortcut_down = 0;
        return TRUE;
    }
    const guint required = IBUS_CONTROL_MASK | IBUS_SHIFT_MASK;
    const guint modifiers = required | IBUS_MOD1_MASK | IBUS_MOD4_MASK |
                            IBUS_SUPER_MASK | IBUS_HYPER_MASK | IBUS_META_MASK;
    if (release || (state & modifiers) != required)
        return FALSE;
    if (key != IBUS_KEY_space && !(key == IBUS_KEY_l && engine->service->language_hotkey))
        return FALSE;
    if (engine->shortcut_down != key) {
        engine->shortcut_down = key;
        push_key(engine, key == IBUS_KEY_space ? TOGGLE : NEXT_LANGUAGE);
    }
    return TRUE;
}

static void destroy(IBusObject *object)
{
    TalkTypeEngine *engine = (TalkTypeEngine *)object;
    leave(engine);
    IBUS_OBJECT_CLASS(talktype_engine_parent_class)->destroy(object);
}

static void talktype_engine_class_init(TalkTypeEngineClass *class)
{
    IBUS_OBJECT_CLASS(class)->destroy = destroy;
    class->enable = enable;
    class->disable = disable;
    class->focus_in = legacy_focus_in;
    class->focus_out = legacy_focus_out;
    class->focus_in_id = focus_in;
    class->focus_out_id = focus_out;
    class->reset = reset;
    class->set_content_type = content_type;
    class->set_surrounding_text = surrounding;
    class->process_key_event = process_key;
}

static void talktype_engine_init(TalkTypeEngine *engine)
{
    (void)engine;
}

static IBusEngine *create_engine(IBusFactory *factory, const char *name, TTIBus *service)
{
    if (!g_str_equal(name, ENGINE_NAME))
        return NULL;
    char *path = g_strdup_printf("/org/freedesktop/IBus/Engine/TalkType/%u",
                                 ++service->next_object);
    TalkTypeEngine *engine = g_object_new(talktype_engine_get_type(),
        "engine-name", name, "object-path", path, "has-focus-id", TRUE,
        "active-surrounding-text", TRUE,
        "connection", ibus_service_get_connection(IBUS_SERVICE(factory)), NULL);
    engine->service = service;
    g_free(path);
    return IBUS_ENGINE(engine);
}

void tt_ibus_free(TTIBus *service)
{
    if (service->factory != NULL) {
        ibus_object_destroy(IBUS_OBJECT(service->factory));
        g_object_unref(service->factory);
    }
    if (service->owns_name && ibus_bus_is_connected(service->bus))
        ibus_bus_release_name(service->bus, COMPONENT_NAME);
    g_clear_object(&service->bus);
    g_queue_clear_full(&service->events, g_free);
    g_main_context_pop_thread_default(service->loop);
    g_main_context_unref(service->loop);
    g_free(service);
}

TTIBus *tt_ibus_new(uint32_t language_hotkey, const char **error)
{
    ibus_init();
    TTIBus *service = g_new0(TTIBus, 1);
    service->language_hotkey = language_hotkey != 0;
    service->loop = g_main_context_new();
    g_main_context_push_thread_default(service->loop);
    service->bus = ibus_bus_new();
    if (!ibus_bus_is_connected(service->bus)) {
        *error = "can't connect to the user IBus daemon";
        tt_ibus_free(service);
        return NULL;
    }
    service->factory = g_object_ref_sink(ibus_factory_new(ibus_bus_get_connection(service->bus)));
    g_signal_connect(service->factory, "create-engine", G_CALLBACK(create_engine), service);
    if (ibus_bus_request_name(service->bus, COMPONENT_NAME, IBUS_BUS_NAME_FLAG_DO_NOT_QUEUE) !=
        IBUS_BUS_REQUEST_NAME_REPLY_PRIMARY_OWNER) {
        *error = "the TalkType IBus component already has an owner";
        tt_ibus_free(service);
        return NULL;
    }
    service->owns_name = TRUE;
    return service;
}

uint32_t tt_ibus_poll(TTIBus *service)
{
    while (g_main_context_iteration(service->loop, FALSE)) {}
    return ibus_bus_is_connected(service->bus);
}

uint32_t tt_ibus_key(TTIBus *service, TTEvent *out)
{
    TTEvent *event = g_queue_pop_head(&service->events);
    if (event == NULL)
        return FALSE;
    *out = *event;
    out->age_us = g_get_monotonic_time() - event->age_us;
    g_free(event);
    return TRUE;
}

void tt_ibus_context(TTIBus *service, TTContext *out)
{
    *out = (TTContext) { 0 };
    TalkTypeEngine *engine = service->active;
    if (ibus_bus_is_connected(service->bus) && engine != NULL && engine->parent.enabled) {
        *out = engine->context;
        if (!(engine->parent.client_capabilities & IBUS_CAP_SURROUNDING_TEXT))
            out->text = NULL;
    }
}

static IBusEngine *target(TTIBus *service, uint64_t editor)
{
    TalkTypeEngine *engine = service->active;
    if (!ibus_bus_is_connected(service->bus) || engine == NULL ||
        !engine->parent.enabled || engine->context.secure ||
        editor != engine->context.editor)
        return NULL;
    return IBUS_ENGINE(engine);
}

uint32_t tt_ibus_request_surrounding(TTIBus *service, uint64_t editor)
{
    IBusEngine *base = target(service, editor);
    if (base == NULL || !(base->client_capabilities & IBUS_CAP_SURROUNDING_TEXT))
        return FALSE;
    ibus_engine_get_surrounding_text(base, NULL, NULL, NULL);
    return TRUE;
}

uint32_t tt_ibus_preedit(TTIBus *service, uint64_t editor, const char *text)
{
    IBusEngine *base = target(service, editor);
    if (base == NULL)
        return FALSE;
    preedit((TalkTypeEngine *)base, text);
    return TRUE;
}

uint32_t tt_ibus_commit(TTIBus *service, uint64_t editor, const char *text, const char *rest)
{
    IBusEngine *base = target(service, editor);
    if (base == NULL)
        return FALSE;
    TalkTypeEngine *engine = (TalkTypeEngine *)base;
    preedit(engine, "");
    if (*text)
        ibus_engine_commit_text(base, ibus_text_new_from_string(text));
    preedit(engine, rest);
    return TRUE;
}

uint32_t tt_ibus_erase(TTIBus *service, uint64_t editor, uint32_t count)
{
    IBusEngine *base = target(service, editor);
    if (base == NULL)
        return FALSE;
    ibus_engine_delete_surrounding_text(base, -(gint)count, count);
    return TRUE;
}

uint32_t tt_ibus_shift_enter(TTIBus *service, uint64_t editor)
{
    IBusEngine *base = target(service, editor);
    if (base == NULL)
        return FALSE;
    TalkTypeEngine *engine = (TalkTypeEngine *)base;
    preedit(engine, "");
    if (engine->gtk4_client) {
        /* The GTK 4 IBus module routes synthetic key events back through its
         * own filter, which drops non-text keybindings such as Shift+Return. */
        ibus_engine_commit_text(base, ibus_text_new_from_static_string("\n"));
    } else {
        guint code = engine->context.gtk_client ? 0 : KEY_ENTER;
        ibus_engine_forward_key_event(base, IBUS_KEY_Return, code, IBUS_SHIFT_MASK);
        ibus_engine_forward_key_event(base, IBUS_KEY_Return, code, IBUS_SHIFT_MASK | IBUS_RELEASE_MASK);
    }
    return TRUE;
}
