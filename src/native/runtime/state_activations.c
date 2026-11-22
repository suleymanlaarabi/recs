static inline void recs_mark_activation(recs_activation *activation)
{
    if (activation->queued)
        return;
    activation->queued = true;
    recs_activations[recs_activation_count++] = activation;
}

static void recs_flush_activations(void)
{
    for (size_t i = 0; i < recs_activation_count; ++i) {
        recs_activation *activation = recs_activations[i];
        activation->queued = false;
        activation->run();
    }
    recs_activation_count = 0;
}
