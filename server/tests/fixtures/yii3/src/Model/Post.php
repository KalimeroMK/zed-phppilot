<?php

declare(strict_types=1);

namespace App\Model;

use Yiisoft\ActiveRecord\ActiveQueryInterface;
use Yiisoft\ActiveRecord\ActiveRecord;

final class Post extends ActiveRecord
{
    public int $id;
    public string $title = '';
    public ?string $summary = null;

    public function tableName(): string
    {
        return '{{%posts}}';
    }

    public function relationQuery(string $name): ActiveQueryInterface
    {
        return match ($name) {
            'author' => $this->hasOne(User::class, ['id' => 'author_id']),
            default => parent::relationQuery($name),
        };
    }
}
