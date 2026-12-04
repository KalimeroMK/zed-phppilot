<?php

namespace App\Console\Commands;

use Illuminate\Console\Command;

class SyncOrdersCommand extends Command
{
    protected $signature = 'orders:sync {--force}';
    protected $description = 'Synchronize orders';
}
