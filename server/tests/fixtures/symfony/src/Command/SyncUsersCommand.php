<?php

declare(strict_types=1);

namespace App\Command;

use Symfony\Component\Console\Attribute\AsCommand;

#[AsCommand(name: 'app:sync-users', description: 'Synchronize users')]
final class SyncUsersCommand
{
}
